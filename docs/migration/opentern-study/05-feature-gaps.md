# 05 — OpenTern feature gaps in Joseph

> **Note (2026-12-15).** Citations in this study reflect the tree as of the study date.
> A later structural refactor moved `adapters/twse.py`, `adapters/alpaca.py` and
> `adapters/sinopac.py` into packages and split `scripts/service.py`, `oms/service.py`,
> `pine/src/natives/mod.rs` and `lwc-chart-port.ts` into modules. Paths that no longer
> exist have package/module replacements; line numbers are historical.
>
> **Re-check (2026-12-16).** The Rust built-in catalogue is on by default now:
> `JOSEPH_SCRIPT_RUST_BUILTINS` defaults to `true` and the images ship the
> `rust` extra. C-31 and C-33 move to HAVE; the remaining `Behind flag` cells
> in the built-in-indicator block (C-28 to C-35) are historical.
>
> **Re-check (2026-12-22).** The 18-commit terminal wave closed the chart-style, news,
> order-flow and walk-forward gaps: A-02, A-05, A-06, A-08, A-09, A-10 (the six variant
> styles), A-12 (Renko, already on origin/main), A-13, A-14, A-15 (kagi, line break and
> point & figure) move to HAVE; A-16 to PARTIAL (the style-settings surface landed; there
> is no ATR method/length selector). E-81, E-83, E-84 (the news widget) move to HAVE;
> E-104 is updated. F-27..F-30, F-32, F-34, F-48, F-49 (the order-flow ladder) move to
> HAVE; F-33 (tick grouping) and F-41 (value/coin toggle) stay open, so WP-F9 landed
> except those two. C-45 (correlation) moves to PARTIAL — the Rust script-engine path is
> proven by the indicator-correlation guest and engine test, but the Python catalog still
> excludes it (single-series `ta` binding), so the catalog-entry half needs a Python-side
> decision. Walk-forward validation now renders in the Strategy panel's Backtest tab.
> The chart-type and order-flow items in the "Largest gaps" list and in Section 3 are
> superseded by this wave; the summary counts above are study-date values.
>
Study date: 2026-12-07. Read-only comparison; nothing in either repository was changed, built or run.

| Source | Revision |
| --- | --- |
| OpenTern | `3b1e4d7c026f587837fbf769f6d52d188d778bd6` (v0.3.17 + 4 commits, CHANGELOG "Unreleased"), `the OpenTern checkout` |
| Joseph | `main` at `61a2c31` ("Size the DEMO seconds windows so they always hold a trade"), `the Joseph checkout` |

**Question.** What can OpenTern do that Joseph cannot do yet? Every row was checked against Joseph's source,
not only its docs. The Pine Script language engine itself (parser, interpreter, `ta.*`/`strategy.*` semantics)
is out of scope; everything a user sees around it is in scope.

**Statuses.**
- **HAVE**: a working equivalent in the user-facing Joseph Terminal (the Next.js app in `joseph-terminal/`) and
  its services, with file:line evidence.
- **PARTIAL**: something exists; the row says what is missing (often "backend only", "Rust shell only" or
  "fewer options").
- **MISSING**: nothing equivalent was found; the evidence cell names what was searched.
- **N/A**: intentionally different by a maintainer decision, which the row cites.

**Decisions used for N/A and annotations.**
- Joseph is hosted and multi-tenant with logins; OpenTern is local-first and single-user with no account
  (proposal 決策摘要 and the "Joseph 專有登入、分享、租戶" line in the feature table). Only the
  local-only or no-account aspect is N/A; the feature itself is still compared.
- Joseph places real orders (LIVE trading, owner decision 2026-11-23); OpenTern never does. Not a gap.
- Joseph's script roles are Indicator, Alert, Strategy and Filter in Rust or Python (proposal 決策摘要). Luau and
  JS/TS are N/A by that decision. Pine is not N/A: it is being ported.
- PostgreSQL is the primary database and SQLite is dev-only; there is no OS code signing (decisions of 2026-12-06).
- Futures and options feeds were deferred on 2026-11-23. Rows that need them are MISSING and marked "deferred".

Evidence paths for Joseph are relative to `the Joseph checkout`; OpenTern paths are relative to
`the OpenTern checkout`.

## Summary

965 OpenTern capabilities, one row each, in eight areas. Statuses are for the Joseph that users run today: the
Next.js Terminal plus the Python and Rust services. Something that exists only in the Rust/Leptos shell
(`crates/terminal-app`), or only in a backend with no UI, counts as PARTIAL at best.

| Area | Rows | HAVE | PARTIAL | MISSING | N/A |
| --- | ---: | ---: | ---: | ---: | ---: |
| A. Charts, scales, workspaces and layouts | 120 | 34 | 33 | 53 | 0 |
| B. Drawing tools and drawing features | 100 | 56 | 21 | 23 | 0 |
| C. Indicators UI, scripting tools, Strategy Report, Lab, screener, engine and runtimes | 144 | 23 | 46 | 73 | 2 |
| D. Market data, providers, symbols, calendars and logos | 124 | 30 | 26 | 68 | 0 |
| E. Market overview, market charts, custom indices, seasonality, watchlists, widgets | 111 | 21 | 21 | 69 | 0 |
| F. Paper trading, order flow (DOM) and alerts | 103 | 27 | 23 | 49 | 4 |
| G. Agent panel, appearance, settings, i18n, keyboard, onboarding | 136 | 14 | 53 | 69 | 0 |
| H. Core platform, transfer, desktop, packaging, release, CI, licensing, tests, docs | 127 | 30 | 35 | 61 | 1 |
| **Total** | **965** | **235** | **258** | **465** | **7** |

The 7 N/A rows: Luau and JS/TS scripts (C-74, C-75); OpenTern's local SQLite workspace database (H-01); the
"when Opentern is closed" setting and the local helper's sound wait (F-98, F-99), which Joseph's server-side alert
service replaces (proposal line 319); and two rows that record Joseph extras rather than gaps (F-23, F-60).

**Caveat on drawings.** 56 drawing rows are HAVE, but many rest only on the MIT npm package
`lightweight-charts-drawing@0.6.2` (`joseph-terminal/packages/drawing-tools/package.json:18`). The proposal
plans to remove that package (proposal line 131). If it goes before WP-B14 lands, about 13 tools become MISSING.

### Largest gaps

1. **Strategy tooling.** There is no Strategy Lab (grid, random and Bayesian optimizer, heatmap, walk-forward,
   Monte Carlo, portfolio backtest). The Strategy Report has 6 metrics against OpenTern's six tabs, with no CSV
   export. The backtest fills only market orders at the next open: no limit, stop or trailing orders, no brackets,
   pyramiding or margin, and no Properties dialog. The Script Editor is a plain textarea with no explorer,
   highlighting, completions or debugger. (C)
2. **Built-in indicator settings.** `crates/indicators` holds exactly OpenTern's 102 IDs, and the Rust set is
   on by default now (`JOSEPH_SCRIPT_RUST_BUILTINS` defaults to `true`; the images ship the `rust` extra), so
   the default catalogue lists all 102 Rust built-ins plus the four Python-only
   built-ins (the six that alias Rust ids serve DEMO mode and extension-less engines). The settings dialog edits inputs and
   one colour per plot, with no templates or saved defaults. (C, P1-d)
3. **Agent panel.** OpenTern has an in-app chat with Claude Code, Codex and Antigravity, permissions, approvals,
   attachments, usage meters and about 40 in-app tools. Joseph now has an in-app agent chat (Tier-1 status and
   Tier-2 conversation panels over Claude Code, Codex and Hermes, with the Hermes ACP approval surface) plus
   external MCP; attachments, usage meters, chat history and the in-app tool set remain open (G).
4. **Market analysis screens.** Charts for markets and indices (0.3.16), custom NSE-style indices, the
   calendar/economic calendar, hotlists and news are all missing. Seasonality is a hidden table that drops
   September to December. The fundamentals data layer has landed (`/v1/fundamentals`, `market_get_fundamentals`;
   `66512ef7`, `9b01240d`) but the Valuation chart and index-board UI that consume it have not (E).
5. **Charts.** 5 of 15 chart types (no Renko, Kagi, Point & Figure, Line Break, Baseline…). There is one
   workspace, a fixed list of 20 intervals, and no chart settings dialog. There are no formula symbols, and
   compare works only on a % scale with at most 3 symbols. 21 keymap actions have no command. (A, G)
6. **Alerts and order flow.** Alerts are evaluated only on closed bars, every 10 s. There are no trigger
   frequencies, expiry, drawn-line, indicator-plot or watchlist alerts, alert lines on the chart, in-app popup or
   sounds. The order books stream in both Market services, but no DOM panel shows them. (F)
7. **Data breadth.** Symbol search is a substring match with no names, typos, prices or star. OpenTern covers 15
   exchange calendars; Joseph has 3. There are no OANDA, IBKR or Upstox charts, no world indices, VIX, MOVE, DXY or
   B3, no EFFR, extended hours, dividend, split or earnings marks, logos or proxy support. Binance spot and OKX
   perpetuals stream but cannot be found in search. (D)
8. **Platform.** There are no versioned database migrations and no `cargo deny` or `cargo audit`. Export and import
   cover only the layout and drawings. The desktop auto-update check is never run. There are no install scripts,
   checksums or ARM64 builds, and no more themes or fonts. The i18n claim is superseded by the 2026-12-22 second
   wave: `@joseph/i18n` ships with en and zh-TW catalogs (the zh-TW values awaiting human review). (H, G)

### Where each part of the OpenTern repository is compared

| OpenTern part | Rows |
| --- | --- |
| `crates/app` (UI) | A, B, C (editor, report, lab, screener), E, F, G |
| `crates/core`: db and migrations, keychain, transfer, handoff, nearby, updater | H1–H3 |
| `crates/core`: calendars, venue days, economy, B3, fuzzing (search), net and relay (proxy) | D, E (economic calendar), H (fuzzing as test infrastructure) |
| `crates/core`: symbol and interval models (`model.rs`, `bartime.rs`) | A-21, A-22, D (symbols, sessions) |
| `crates/data`: providers, capabilities, hub, cache, books, fundamentals, earnings, overview, lists | D, E, F (books in the DOM) |
| `crates/engine`: broker, report, quant | C |
| `crates/engine`: paper, alerts | F |
| `crates/series`: study, built-ins, profile, drawings | C, B (profiles and script drawings) |
| `crates/script`: Luau, QuickJS JS/TS, Python bridge; `python/opentern` SDK | C (script runtime rows, C-68 to C-76) |
| `scripts/`, `packaging/`, `install.sh`, `install.ps1`, `site/`, CLI flags | H3–H6 |
| `deny.toml`, `THIRD-PARTY-LICENSES.txt`, `.github/workflows` | H7 |
| Test infrastructure: UI driver, oracles, fuzzing, corpora, conformance | H8 |
| Performance and `docs/metrics.md` | H9 (client budgets), C (report metrics) |
| `docs/`, `AGENTS.md`, `CLAUDE.md`, `CONTRIBUTING.md` | H10 |
| CHANGELOG since 0.3.15 (Unreleased, 0.3.17, 0.3.16) | Each item has a row in its area: 17 rows cite Unreleased, 37 cite 0.3.17 and 49 cite 0.3.16. The Pine-language fixes (argument order, duplicate arguments, named points) are out of scope. |

## 1. Feature tables by area

### A. Charts, scales, workspaces and layouts

OpenTern paths are relative to `the OpenTern checkout` (`app/` = `crates/app/src/`). Joseph paths are relative to `the Joseph checkout` (`jt/` = `joseph-terminal/`, `web/` = `jt/apps/web/src/`, `lwc` = `jt/packages/chart-core/src/adapters/lwc/lwc-chart-port.ts`). "Rust shell" = `crates/terminal-app`, which users do not run yet.

| # | Feature | OpenTern evidence | Joseph | Joseph evidence | What is missing |
|---|---|---|---|---|---|
| A-01 | Chart type: Candles | app/chart/style.rs:23; README Features | HAVE | web/shell/top-bar.tsx:64; lwc:565 | — |
| A-02 | Chart type: Hollow candles | app/chart/style.rs:25 | HAVE | workspace.schema.json `ChartType` (`hollow_candles`); chart-core `lwc-render-variants.ts` (per-bar body fill) | — |
| A-03 | Chart type: Bars (OHLC) | app/chart/style.rs:26 | HAVE | lwc:542 | — |
| A-04 | Chart type: Line | app/chart/style.rs:28 | HAVE | lwc:549 | — |
| A-05 | Chart type: Line with markers | app/chart/style.rs:29 | HAVE | workspace.schema.json `ChartType` (`line_markers`); `lwc-render-variants.ts` (LWC `pointMarkersVisible`) | — |
| A-06 | Chart type: Step line | app/chart/style.rs:30 | HAVE | workspace.schema.json `ChartType` (`step_line`); `lwc-render-variants.ts` (LWC `lineType` step) | — |
| A-07 | Chart type: Area | app/chart/style.rs:31 | HAVE | lwc:557 | Fill colours fixed (no settings) |
| A-08 | Chart type: Baseline (level as % of pane, up/down colours) | app/chart/style.rs:32,169 | HAVE | workspace.schema.json `ChartType` (`baseline`) + `baseline.level_percent` (default 50); shell/chart-style-fields.tsx; up/down colours follow the chart colours | — |
| A-09 | Chart type: Columns | app/chart/style.rs:33 | HAVE | workspace.schema.json `ChartType` (`columns`); `lwc-render-variants.ts` (histogram of closes) | — |
| A-10 | Chart type: High-low | app/chart/style.rs:34 | HAVE | workspace.schema.json `ChartType` (`high_low`); `lwc-render-variants.ts` (custom series) | — |
| A-11 | Chart type: Heikin Ashi (live ticks update incrementally) | app/chart/transform.rs:11,21 | HAVE | jt/packages/chart-core/src/transforms/heikin-ashi.ts:23; lwc:1041 | — (see A-17 for studies on HA bars) |
| A-12 | Chart type: Renko (box = ATR(14) or fixed) | app/chart/transform.rs:85; style.rs:461 | HAVE | workspace.schema.json `ChartType` (`renko`) + `renko.brick_size`; shell/renko.ts `toRenkoBricks`/`autoRenkoBrickSize` (landed on origin/main before this wave) | — (the auto box is the mean true range of the newest bars, not strictly ATR-14) |
| A-13 | Chart type: Line Break (number of lines) | app/chart/transform.rs:116 | HAVE | chart-core transforms/line-break.ts; workspace.schema.json `line_break.lines` (default 3); shell/chart-style-fields.tsx | — |
| A-14 | Chart type: Kagi (reversal ATR or fixed) | app/chart/transform.rs:157 | HAVE | chart-core transforms/kagi.ts + box-size.ts (ATR-14 Wilder); workspace.schema.json `kagi.reversal` (auto = ATR-14); chart-style-fields.tsx | — |
| A-15 | Chart type: Point & Figure (box size, reversal boxes) | app/chart/transform.rs:194 | HAVE | chart-core transforms/point-figure.ts + box-size.ts (ATR-14 Wilder); workspace.schema.json `point_figure.box_size` (auto = ATR-14) + `reversal` (default 3) | — |
| A-16 | Brick/box settings: method ATR/Traditional, ATR length, size, reversal, lines | app/dialogs/chart_settings.rs:451-496 | PARTIAL | shell/chart-style-fields.tsx (top-bar style fields) + workspace.schema.json `renko`/`kagi`/`line_break`/`point_figure`/`baseline` settings | Size, reversal and line-count fields landed; no ATR/Traditional method or ATR-length selector (the auto size is a fixed ATR-14 Wilder derivation) |
| A-17 | Studies and strategies run on the transformed bars (HA, Renko, Kagi, LB, P&F) as on TradingView | docs/notes/charts-ui.md:168-175 | MISSING | docs/USER_MANUAL.md:87 ("Heikin Ashi display only, never used for signals"); studies run on raw candles in the engine | Feed transformed bars to study/strategy runs |
| A-18 | Transformed charts rebuild once per tick batch (no backlog freeze) | CHANGELOG 0.3.17 (Fixed "No freeze after minimized"); charts-ui.md:565 | MISSING | — (no transformed types) | Batch rebuild when A-12..A-15 land |
| A-19 | Bars-style favourites: starred styles as top-bar buttons, menu rows with stars | CHANGELOG 0.3.14 (l.87, 90); charts-ui.md:214 | MISSING | web/shell/top-bar.tsx:118 (plain `<select>`) | Star per style, top-bar buttons |
| A-20 | Symbol style settings: up/down body, border, wick colours; body/border/wick on/off; colour on previous close; line colour/width; area fill | app/chart/style.rs:150-176; dialogs/chart_settings.rs:384-446; CHANGELOG 0.3.15 (candle wicks) | MISSING | lwc:539-572 (colours fixed from theme) | Every setting |
| A-21 | Custom intervals count x unit (7m, 3h, 2D, 3M, 90s...) | app/../core/src/model.rs:29-79; README Features | PARTIAL | jt/packages/contracts/schemas/common.schema.json:133-158 (20 fixed values); jt/packages/terminal-shell/src/timeframes.ts:56 (others refused) | Arbitrary count; e.g. 7m, 3h, 2D, 5D, 2W, 3M not offered; contract is an enum |
| A-22 | Seconds intervals | core/src/model.rs:20,71 | HAVE | common.schema.json:138-141 (1s/5s/15s/30s, trade-built) | Only 4 fixed seconds values |
| A-23 | Type a number anywhere to change the interval (`5`, `45`, `4h`, `D`) | README Keyboard | PARTIAL | web/shell/timeframe-menu.tsx:60 (typed box inside the menu only) | Global type-to-interval |
| A-24 | Starred intervals in top bar; menu stays open while starring | CHANGELOG 0.3.14 (l.90) | HAVE | web/shell/timeframe-menu.tsx:200 | — |
| A-25 | Scroll-back history paging | README Features | HAVE | web/shell/chart-pane.tsx:435,912 | — |
| A-26 | Date-range bar 1D/5D/1M/3M/6M/YTD/1Y/5Y/All (sets interval and fits span) | app/shell.rs:1475-1495; CHANGELOG 0.3.8 (l.265) | MISSING | searched YTD, 5D, range preset | Whole bar |
| A-27 | "Scroll to the most recent bar" button | app/chart/ui.rs:2081 | MISSING | searched scrollToRealTime | Button |
| A-28 | Each chart restores its zoom and scroll after restart | charts-ui.md:194-197; CHANGELOG 0.3.9 (l.203) | HAVE | workspace.schema.json `visible_range`; web/shell/chart-pane.tsx:412,545 | — |
| A-29 | Log scale (Alt L) | README Keyboard; app/shell.rs:1400 | HAVE | web/shell/top-bar.tsx:73; jt/packages/terminal-shell/src/keymap.ts:433 | — |
| A-30 | Percent scale (Alt P) | app/shell.rs:1385,1420 | HAVE | top-bar.tsx:73; keymap.ts:434 | — |
| A-31 | Auto scale toggle ("auto" button, Alt U) | app/shell.rs:1368,1394 | PARTIAL | LWC autoscale default and axis double-click reset only; `chart.scale.auto` unmapped (jt/packages/terminal-shell/src/keymap.ts:425) | Auto button, Alt U |
| A-32 | Locked/manual price range; drag keeps autoscale, price pan only when auto off | CHANGELOG 0.3.9 (l.219); charts-ui.md:156 | HAVE | LWC price-scale drag defaults; lwc:413 | — |
| A-33 | Wheel over price scale zooms it; wheel/drag on time scale zooms (TradingView maths) | CHANGELOG 0.3.9 (l.218); charts-ui.md:150 | HAVE | lwc:413-433; LWC time-scale defaults | Compare's own scale (no own scale, A-46) |
| A-34 | Scale price chart only (autoscale fits candles, ignores studies) | app/chart/style.rs:199; CHANGELOG 0.3.13 (l.106) | MISSING | searched price_only, "price chart only" | Option and autoscale provider |
| A-35 | Price-scale right-click menu (auto, price only, log, percent, scale settings) | app/app.rs:1529; charts-ui.md:517 | MISSING | lwc:446 (contextmenu goes to the chart menu only) | Menu |
| A-36 | A / L / % toggles under every price scale (also a compare's own scale) | docs/ui-backlog.md:74-76 | MISSING | top-bar selects only | Per-scale toggles |
| A-37 | "+" beside the price scale: add alert or horizontal line at that price | charts-ui.md:136; CHANGELOG 0.3.8 (l.254) | PARTIAL | web/shell/chart-grid.tsx:89 ("Draw a horizontal line" in right-click menu, starts the tool, not at the price) | "+" button, alert at price, line placed at price |
| A-38 | Last price line and label (switchable) | app/chart/style.rs:188; chart_settings.rs:549-550 | PARTIAL | lwc:539 (always on) | Toggles |
| A-39 | Countdown to bar close on the price label (ticks each second) | chart_settings.rs:551; CHANGELOG 0.3.8 (l.272) | PARTIAL | web/shell/chart-pane.tsx:1118 (header chip); jt/packages/terminal-shell/src/timeframes.ts:264 | On the price label; on/off toggle |
| A-40 | High and low price labels | app/chart/style.rs:195 | MISSING | searched high_low_labels | Labels and toggle |
| A-41 | Indicator value labels on the scale (switchable) | app/chart/style.rs:194; chart_settings.rs:554 | PARTIAL | lwc:685,806 (always on) | Toggle |
| A-42 | Price precision override (Default, 0..n decimals) | app/chart/style.rs:177; chart_settings.rs:499 | MISSING | precision from tick size only (jt/packages/chart-core/src/chart-port.ts SeriesConfig.tickSize) | Setting |
| A-43 | Chart time zone: Exchange, UTC, this computer, any city (searchable); clock in the bottom bar opens the picker | app/chart/style.rs:137; app/timezones.rs:131; app/shell.rs:1428-1449; CHANGELOG 0.2.5 (l.604) | PARTIAL | jt/packages/chart-core/src/time-scale.ts:1-12 (exchange-local or UTC, automatic) | Picker, UTC/local/city choice, clock |
| A-44 | Price and time axis labels (nice price steps; time labels weighted year > month > day > hour, in the chart time zone); crosshair labels | app/chart/scale.rs:1-4,33,134 | HAVE | LWC time/price scales; jt/packages/chart-core/src/time-scale.ts:1-12 (seconds, dates, exchange-local) | — (Joseph adds session-break lines, which OpenTern lacks) |
| A-45 | Compare: same % scale | app/chart/mod.rs:85-90 | PARTIAL | jt/packages/chart-core/src/chart-port.ts (CompareSeriesSpec, left % axis); jt/packages/terminal-shell/src/workspace.ts:84 (`MAX_COMPARE = 3`) | Capped at 3 symbols (schema maxItems 3) |
| A-46 | Compare: new price scale (own axis; drag, double-click fit, right-click) | app/chart/mod.rs:91-92; ui-backlog.md:46-49 | MISSING | chart-port.ts (only % axis) | Mode |
| A-47 | Compare: new pane (own candles and scale) | app/chart/mod.rs:93-94 | MISSING | — | Mode |
| A-48 | Compare legend row: hide/show, remove, "..." menu (mode, colour), own log/% | app/chart/ui.rs:4106-4120; app/app.rs:2289 | PARTIAL | web/shell/chart-pane.tsx:1170-1195 (chip with remove) | Hide, colour, mode switch, own log/% |
| A-49 | Formula symbols (`BTCUSDT/ETHUSDT`, `(A+B)/2`, `NSE:RELIANCE*2`) charted as OHLC, legs streamed and time-joined | crates/data/src/expr.rs:1-7,194,334; README Features | MISSING | searched formula, expr, ratio in jt/, crates/, joseph-market-engine/src | Parser, leg join, Market analytic series API |
| A-50 | Formulas in symbol search: resolved at once, autocomplete per term, "&" tickers, deep formulas safe | ui-backlog.md:65-69,91; CHANGELOG 0.2.3 (l.702), 0.3.2 (l.382) | MISSING | — | Search integration |
| A-51 | Workspaces: a row of tabs, each its own charts + grid + sync | app/workspaces.rs:101-150; CHANGELOG 0.3.9 (l.203) | PARTIAL | one workspace `default` (web/composition/runtime.ts:380); chart tabs page the grid (web/shell/chart-tabs.tsx; jt/packages/terminal-shell/src/workspace.ts:632). Rust shell only: crates/terminal-app/src/workspace.rs:96 | Several workspaces in the user-facing Terminal |
| A-52 | New workspace Ctrl T (blank chart, symbol search open, appended at end) | app/workspaces.rs:185; CHANGELOG 0.3.10 (l.192) | PARTIAL | web/shell/chart-tabs.tsx:92 ("+" adds a chart tab); `workspace.new` unmapped (keymap.ts:425) | Shortcut, blank chart with search |
| A-53 | Close workspace Ctrl W, middle-click, Close others (never the last) | app/workspaces.rs:245,266 | PARTIAL | chart-tabs.tsx:23,114 (× and Delete key) | Shortcut, middle-click, Close others |
| A-54 | Reopen closed workspace Ctrl Shift T (last 10) | app/workspaces.rs:276 | MISSING | Rust shell only: crates/terminal-app/src/workspace.rs:10,105 | Reopen |
| A-55 | Rename workspace (double-click, menu); default name = main chart's ticker | app/workspaces.rs:283-298,405 | MISSING | tab label fixed `symbol · tf` (chart-tabs.tsx:24); Rust shell has it | Rename |
| A-56 | Reorder workspaces by drag | app/workspaces.rs:299,669 | MISSING | searched drag in chart-tabs.tsx | Drag reorder |
| A-57 | Duplicate workspace | app/workspaces.rs:215 | MISSING | Rust shell only (workspace.rs:100) | Duplicate |
| A-58 | Switch workspace Ctrl Tab / Ctrl Shift Tab / Alt 1..9 | app/workspaces.rs:175; README Keyboard | PARTIAL | chart-tabs.tsx:18-22 (arrow keys in the tab list); `workspace.*` unmapped (keymap.ts:425) | Shortcuts |
| A-59 | Only the shown workspace loads and streams | charts-ui.md:178-180 | HAVE | chart-tabs.tsx:19 doc; workspace.ts:632 (only visible page mounted) | — |
| A-60 | Up to 8 charts in 15 grids (3 columns/rows, big-left, 5, 6, 7...) | app/multi.rs:25-61 | PARTIAL | jt/packages/terminal-shell/src/workspace.ts:31 (1, 2h, 2v, 4, 8) | 10 grids (3, 5, 6, 7 charts, uneven) |
| A-61 | Drag edges between charts to resize; saved; reset from layout menu | app/multi.rs:145,165; CHANGELOG 0.3.9 (l.208) | PARTIAL | web/shell/chart-grid.tsx:252-280; jt/packages/terminal-shell/src/layout-sizes.ts:83 | Reset sizes command |
| A-62 | Maximize the active chart (Alt Enter) and Alt+arrows inside it | app/multi.rs:362,443 | MISSING | `chart.maximize.toggle` unmapped (keymap.ts:425); searched maximi in web/ (heatmap only) | Maximize |
| A-63 | Alt + arrows move to the neighbouring chart | app/multi.rs:453 | HAVE | web/features/shell/shell-features.ts:184 | — |
| A-64 | Sync symbol, interval, crosshair, date range | app/multi.rs:255-261 | HAVE | web/shell/top-bar.tsx:270-290; workspace.ts:270 (also link groups A-D) | — |
| A-65 | Sync "time" (follow scroll position, keep each chart's zoom) | app/multi.rs:259,861-900 | MISSING | viewport sync copies the whole range (chart-pane.tsx:952-964) | Time-only sync |
| A-66 | Synced crosshair shows time label, and price line + label on charts of the same symbol | CHANGELOG 0.3.16 (Fixed) | PARTIAL | lwc:1500-1520; web/shell/chart-pane.tsx:870-877 | Price line drawn on every synced chart even for other symbols (wrong price); needs same-symbol guard |
| A-67 | Date-range sync correct across chart widths and after resize | CHANGELOG 0.3.9 (l.235) | HAVE | time-range based (chart-pane.tsx:952) | — |
| A-68 | Charts in their own windows (from chart menu or layout menu), saved with the layout, restored at position | app/windows.rs:30-115; CHANGELOG 0.3.17 | HAVE | web/shell/chart-grid.tsx:154 (pop-out button); jt/packages/terminal-shell/src/detach.ts:86; docs/USER_MANUAL.md:238 | Entry in right-click/layout menu |
| A-69 | Named layouts: save, rename, make a copy, new, open, delete; autosaved | app/layouts.rs:20-144; charts-ui.md:144 | PARTIAL | one autosaved document (jt/packages/terminal-shell/src/persistence.ts:495) | Layout list and its actions |
| A-70 | Alt PgDn / Alt PgUp open the next / previous saved layout | CHANGELOG 0.3.10 (l.173); app/layouts.rs:53 | PARTIAL | web/features/shell/shell-features.ts:169 (cycles grid shape instead) | Needs A-69 |
| A-71 | Layout export/import as JSON | README Features | HAVE | persistence.ts:397; web/features/shell/shell-features.ts:207; web/features/shell/chart-tools-feature.ts (workspace.import) | — |
| A-72 | Chart templates: save, apply (click row), delete | CHANGELOG 0.3.10 (l.195); chart_settings.rs:101-171 | HAVE | jt/packages/terminal-shell/src/templates.ts:126; web/shell/templates-menu.tsx:85-128 | Template holds type/scale/volume/studies/session breaks only (no colours exist) |
| A-73 | Default chart template for new charts (star) | CHANGELOG 0.3.10 (l.195); chart_settings.rs:165-167 | MISSING | templates-menu.tsx (no default) | Star/default |
| A-74 | Templates (chart, indicator) in export/import JSON | README Features | MISSING | templates only in localStorage (templates.ts:21); web/features/shell/workspace-files.ts (no templates) | Export/import of templates |
| A-75 | Chart settings dialog: Symbol / Status line / Scales and lines / Canvas tabs, Ok/Cancel, Template menu | app/dialogs/chart_settings.rs:202-310 | MISSING | searched "chart settings", ChartSettings in web/ and packages | Whole dialog and the ChartState fields behind it |
| A-76 | Status line toggles: title, OHLC, bar change, volume, indicator titles/inputs/values | app/dialogs/chart_settings.rs:531-537 | MISSING | — | Toggles |
| A-77 | Canvas: solid/gradient background, grid lines (vert/horz colour, on/off), crosshair colour and line style, scale text colour and size | app/chart/style.rs:208-222; chart_settings.rs:578-608; ui-backlog.md:113 | MISSING | lwc:362-395 (fixed from theme) | Every setting |
| A-78 | Symbol watermark | app/chart/style.rs:223; chart_settings.rs:609 | MISSING | searched watermark | Watermark |
| A-79 | Apply to all charts (every chart of every workspace) | CHANGELOG 0.3.10 (l.172); app/workspaces.rs:355 | MISSING | — | Option |
| A-80 | Candles and canvas follow the app theme; volume bars take the candles' colours | CHANGELOG 0.3.10 (l.171) | HAVE | web/shell/chart-pane.tsx:256,269 (remount with CSS tokens on theme change) | — |
| A-81 | Colours set per theme are kept per theme (switching back restores them) | app/chart/style.rs:224-233,432; CHANGELOG 0.3.10 (l.171) | MISSING | no custom colours | Per-theme colour store |
| A-82 | Volume pane | chart studies (Volume built-in) | HAVE | web/shell/layers-menu.tsx:103; lwc:632 | — |
| A-83 | Extended trading hours: EXT button, Chart settings → Session, apply to all; clean stray ext prints | app/shell.rs:1414; chart_settings.rs:359-363; CHANGELOG 0.3.10 (l.168,180) | MISSING | crates/market-feeds/src/yahoo/mod.rs:369 (`includePrePost=false`); no UI | Data and toggle |
| A-84 | Pre/post-market price label and dotted line on the scale; legend sun/moon with price | CHANGELOG 0.2.12 (l.486); style.rs:192-193 | MISSING | searched pre-market, after hours in web/ | Label, line, legend glyph |
| A-85 | Dividend adjustment toggle (ADJ) | app/shell.rs:1407-1413 | PARTIAL | web/shell/chart-pane.tsx:1066-1082 (provider adjustment shown as a chip) | User toggle |
| A-86 | Corporate markers on chart: dividends (D), splits (S), earnings (E, beat/miss) | app/chart/ui.rs:3370; CHANGELOG 0.2.5 (l.617) | MISSING | searched dividend/earnings in web/shell (chip text only) | Markers (data from data area) |
| A-87 | Funding rate and time to next payment in the chart legend (perps) | CHANGELOG 0.3.1 (l.392); app/chart/ui.rs:3933 | PARTIAL | web/features/market-info/market-info-feature.tsx:382 (side panel) | In chart legend, countdown |
| A-88 | Market open/closed, delayed-data label, "no new prices for N min" | CHANGELOG 0.2.12 (l.488); app/chart/ui.rs:3861 | HAVE | web/shell/chart-pane.tsx:1094,1131,1357 | — |
| A-89 | Legend: symbol title, OHLC, volume | app/chart/ui.rs (legend) | HAVE | web/shell/chart-pane.tsx:1213-1240 | — |
| A-90 | Legend: bar change value | chart_settings.rs:533 | PARTIAL | web/shell/data-window.tsx:155 (Data window only) | In legend |
| A-91 | Legend: indicator values on each row | chart_settings.rs:537 | PARTIAL | web/shell/python-studies.tsx:518 (name and inputs; values only in Data window) | Values in legend |
| A-92 | Legend row buttons: hide/show, settings, source code, remove, more | app/chart/ui.rs:4109-4205 | HAVE | web/shell/python-studies.tsx:523-580 | "More" menu |
| A-93 | Collapse the legend (fold indicator rows), remembered per chart | CHANGELOG 0.3.9 (l.202); app/chart/ui.rs:4325 | MISSING | searched collapse in python-studies.tsx | Button and saved flag |
| A-94 | Legend that overflows shows "N more" (names on hover, click opens Object tree) | CHANGELOG 0.3.9 (l.229) | MISSING | — | Overflow row |
| A-95 | Data window (date, OHLC, change, volume, compares, study values) | app/objects.rs:127-185 | HAVE | web/shell/data-window.tsx:271; chart-pane.tsx:1271 | — |
| A-96 | Object tree: indicators and drawings with show/hide, lock, settings, remove | app/objects.rs:1-120 | PARTIAL | web/features/drawing/objects-panel.tsx:9 (drawings only); indicators in web/shell/layers-menu.tsx | Indicators in the tree |
| A-97 | Undo/redo of drawings (Ctrl Z / Ctrl Y / Ctrl Shift Z, top-bar buttons) | app/chart/mod.rs:1937-1990 | HAVE | web/features/drawing/drawing-feature.ts:59-67; web/shell/drawing-toolbar.tsx:404 | — |
| A-98 | Undo/redo of an alert moved on the chart | app/chart/mod.rs:352-363,1944 | MISSING | no alert lines (A-104) | Alert-move undo step |
| A-99 | Chart right-click menu: reset view, copy price, add alert at price, remove drawings (undoable), remove indicators (asks once), chart settings, open in new window | app/app.rs:1623; charts-ui.md:55-60; CHANGELOG 0.3.9 (l.209) | PARTIAL | web/shell/chart-grid.tsx:60-106 (copy price, horizontal line); web/features/trading/index.ts:116 (trade at price) | Reset view, alert at price, remove drawings/indicators, chart settings, new window |
| A-100 | Indicator panes resizable by dragging, heights saved | app/chart/ui.rs:1225-1228; app/chart/mod.rs:227 | PARTIAL | lwc:372 (`enableResize`), lwc:755 (stretch factors recomputed) | Heights not saved |
| A-101 | Hidden indicators fold their pane away | CHANGELOG 0.3.11 (l.147) | HAVE | web/shell/python-studies.tsx:254 (only visible studies drawn; pane removed, legend row stays dimmed at :515) | Animated fold |
| A-102 | Bar replay: click a bar to start, chart cut back, live data held behind, no history paging | app/chart/replay.rs:1-110; README Features | HAVE | jt/packages/terminal-shell/src/replay.ts:85; web/shell/chart-pane.tsx:343,632,900 | — |
| A-103 | Replay controls: play/pause, step, speed, jump to real time, re-select bar | app/chart/replay.rs:249-322 | PARTIAL | web/shell/replay-bar.tsx:93-126 (step ±1, play, speed, back to live) | Re-select start bar while replaying |
| A-104 | Replay speeds 10 s ... 0.03 s per bar (6 steps) | app/chart/replay.rs:16-23 | PARTIAL | replay.ts:23 (1, 2, 5, 10 bars/s) | Slower (10 s, 3 s/bar) and faster (33 bars/s) |
| A-105 | Studies and strategies see only replayed bars; strategy trades appear as replay reaches them | app/chart/replay.rs:1-4 | PARTIAL | web/shell/python-studies.tsx:85 (study results cut at cursor); web/shell/strategy-preview.ts:30-55 (no replay cut) | Strategy marks cut at cursor |
| A-106 | Snapshot saved as PNG (Alt S) | app/snapshot.rs:8-30; README Keyboard | HAVE | web/features/shell/chart-tools-feature.ts:167-195 (download with provenance caption) | — |
| A-107 | Snapshot copied to clipboard | app/snapshot.rs:10 | MISSING | searched clipboard in chart-tools-feature.ts | Copy |
| A-108 | Snapshot of the whole chart area (every chart of the grid, legends included) | app/snapshot.rs:1-2 | PARTIAL | lwc:1614 (active chart canvas; HTML header/legend replaced by a caption) | Grid capture, legends |
| A-109 | Price alerts as tags on the price scale and as lines (drag to move, right-click edit, look settings) | CHANGELOG 0.3.13 (l.104), 0.3.9 (l.206); app/chart/style.rs:200-207 | MISSING | web/features/alerts/index.ts (registers no chart layer; only trading does, web/features/trading/index.ts:123) | Tags, lines, drag, style (alerts area owns the alert side) |
| A-110 | Strategy trade marks: arrows with signal label ("Long +1"), quantity row, magenta exits, one arrow on reversals | CHANGELOG 0.3.16 (Fixed "Strategy execution marks"); app/chart/mod.rs:387-432 | PARTIAL | web/shell/python-painter.ts:509-534 (green/red arrows, "Entry"/"Exit") | Signal id/comment, quantity, exit colour, reversal total qty |
| A-111 | Trade-mark style options (trades, signal labels, quantity) under strategy Properties → Style | app/chart/mod.rs:398-412 | MISSING | — | Options |
| A-112 | Entry→exit trade links and open-position average line | app/chart/mod.rs:390-393 | MISSING | — | Links, position line |
| A-113 | Script drawing objects (labels, lines, boxes, tables, line fills, polylines) | app/chart/scripted.rs:1-3 | HAVE | web/shell/python-painter.ts (kinds label, line, box, table, linefill, polyline, shape) | — |
| A-114 | Interactive script inputs: time/price points placed before confirmation and dragged on the chart; Reset points | app/chart/input_markers.rs:1-2; CHANGELOG 0.3.13 | MISSING | searched interactive inputs, confirm in web/ | Placement UI and input schema |
| A-115 | Heavy built-ins and scripts run off the UI thread | app/chart/jobs.rs:1-11; CHANGELOG 0.3.17 | HAVE | studies computed by the engine (docs/USER_MANUAL.md:133) | — |
| A-116 | Processing continues while the window is minimized; alerts fire on time | CHANGELOG 0.3.17 (Fixed) | HAVE | alerts evaluated server-side (docs/USER_MANUAL.md:191) | — |
| A-117 | Redraw capped near 30 fps for streamed prices | CHANGELOG 0.3.17 (Fixed "Lighter while prices stream") | PARTIAL | LWC paints per animation frame; chart-pane re-renders header per update (no cap found) | Explicit cap / batching of React updates |
| A-118 | Full screen (Shift F) | README Keyboard | MISSING | `app.fullscreen.toggle` unmapped (keymap.ts:425) | Command |
| A-119 | Popup fade/grow and eased hovers | app/popups.rs; app/motion.rs; charts-ui.md:439-446 | PARTIAL | web/styles/components.css (CSS transitions) | Not compared in detail |
| A-120 | Blank chart with "Pick a symbol" empty state | charts-ui.md:190-198 | MISSING | new tab copies the active symbol (workspace.ts addChart) | Blank chart state |

### B. Drawing tools and drawing features

Notes on evidence:
- OpenTern paths are under `crates/app/src/` unless they say otherwise. `draw.rs` = `chart/draw.rs`, `dui.rs` = `chart/drawing_ui.rs`.
- Joseph paths are relative to `the Joseph checkout`. `web/` = `joseph-terminal/apps/web/src/`, `jt/` = `joseph-terminal/packages/`.
- **REF(kind)** = tool `reference.<kind>` from the MIT npm package `lightweight-charts-drawing@0.6.2`. It is bridged by `jt/drawing-tools/src/reference/index.ts:533` (`REFERENCE_TOOLS`, 86 kinds) and registered in `web/features/drawing/drawing-feature.ts:204`. When reference tools exist, the left toolbar shows **only** `reference.*`, `zone-box` and the two engine-backed tools (`web/shell/drawing-toolbar.tsx:241-249`). The 37 first-party tools stay registered, but only keyboard shortcuts can reach them.
- The proposal plans to remove that bridge (`docs/migration/OPENTERN_RUST_MIGRATION_PROPOSAL.md:131`). Every HAVE that rests only on REF goes away when the bridge is removed, unless a first-party or Rust tool replaces it first. See WP-B14.
- Tool settings for REF drawings (levels, text placement, sizing, toggles) can be edited only as **raw JSON** in "Drawing settings → Style" (`web/shell/reference-settings.tsx:180-193`). This section rates that as PARTIAL ("JSON only").
- REF documents carry only `color`, `line_width` and `line_style` in their canonical style (`reference/index.ts:348-366, 397-401`). So the style bar never shows Fill or Extend toggles for the tools the toolbar actually offers (`web/shell/drawing-style-bar.tsx:121, 276`).

| # | Feature | OpenTern evidence | Joseph | Joseph evidence | What is missing |
|---|---|---|---|---|---|
| B-01 | Cross (pointer, Esc) | draw.rs:20, :229 | HAVE | web/shell/drawing-toolbar.tsx:323-332; drawing-feature.ts:114 (`drawing.pointer`) | — |
| B-02 | Eraser tool (click a drawing to delete it, Alt+Shift+E) | draw.rs:21; dui.rs:299-308 | MISSING | searched eraser in web/, jt/drawing-core; keymap action `drawing.tool.eraser` exists (jt/contracts/keymap/default-keymap.json) but has no entry in `ACTION_COMMANDS` (jt/terminal-shell/src/keymap.ts:425-480); exists only in the Rust shell (crates/terminal-app/src/drawings.rs:234) | Eraser pointer mode and its command in the Next.js Terminal |
| B-03 | Zoom in tool (drag a range; tool drops after one use) | draw.rs:23; dui.rs:211-226 | MISSING | no command for `drawing.tool.zoom`; Rust shell only (crates/terminal-app/src/drawings.rs:422) | Range-zoom pointer mode |
| B-04 | Measure tool (click-click or drag: change, %, bars, time, volume; not saved) | draw.rs:24-26; dui.rs:160-205; draw.rs:2641 | MISSING | Joseph's "Measure" group holds only the saved price, date and date-price range drawings; `drawing.tool.measure` has no command; Rust shell only (crates/terminal-app/src/ui/chart.rs:1247) | Ephemeral measure tool |
| B-05 | Trend line | draw.rs:27 | HAVE | REF(trend-line); jt/drawing-tools/src/trendline | — |
| B-06 | Ray | draw.rs:28 | HAVE | REF(ray); drawing-tools/src/ray | — |
| B-07 | Extended line | draw.rs:29 | HAVE | REF(extended-line) | — |
| B-08 | Arrow (line with an arrowhead) | draw.rs:30 | HAVE | REF(arrow); drawing-tools/src/arrow | — |
| B-09 | Horizontal line | draw.rs:31 | HAVE | REF(horizontal-line) | — |
| B-10 | Horizontal ray | draw.rs:32 | HAVE | REF(horizontal-ray) | — |
| B-11 | Vertical line | draw.rs:33 | HAVE | REF(vertical-line) | — |
| B-12 | Cross line | draw.rs:34 | HAVE | REF(cross-line) only | Depends on the bridge (WP-B14) |
| B-13 | Parallel channel | draw.rs:35 | HAVE | REF(parallel-channel) | — |
| B-14 | Regression trend (σ lines, Pearson's R) | draw.rs:57, :1637 | HAVE | engine-backed `regression-channel` (jt/drawing-tools/src/regression-channel/index.ts:86-100) plus REF(regression-trend) | — |
| B-15 | Flat top/bottom | draw.rs:59 | HAVE | REF(flat-top-bottom) only | Depends on the bridge |
| B-16 | Fib retracement | draw.rs:36 | HAVE | REF(fib-retracement) | — |
| B-17 | Trend-based Fib extension | draw.rs:37 | HAVE | REF(trend-based-fib-extension) | — |
| B-18 | Fib time zone | draw.rs:61, :1698 | HAVE | REF(fib-time-zone) | — |
| B-19 | Pitchfork | draw.rs:38 | HAVE | REF(pitchfork), REF(schiff-pitchfork), REF(modified-schiff-pitchfork) | — |
| B-20 | Path (click points, double-click ends) | draw.rs:39 | HAVE | REF(path), REF(polyline) | — |
| B-21 | Triangle | draw.rs:40 | HAVE | REF(triangle) | — |
| B-22 | ABCD pattern (leg ratios **and the point where AB = CD**) | draw.rs:63; charts-ui.md:37-38 | PARTIAL | REF(abcd-pattern): the library scene draws only the BC/AB and CD/BC ratios (lightweight-charts-drawing es.js `dc()`) | The AB = CD projection marker |
| B-23 | XABCD pattern (0.3.16): 5 clicks; AB/XA, BC/AB, CD/BC, AD/XA | draw.rs:73; CHANGELOG 0.3.16 | HAVE | REF(xabcd-pattern) (`reference/index.ts` `describe` gives all four ratios) | — |
| B-24 | Head and shoulders (neckline **and measured target**) | draw.rs:65, :1715; charts-ui.md:35-36 | PARTIAL | REF(head-and-shoulders); first-party draws the neckline only (jt/drawing-tools/src/head-and-shoulders/index.ts:37-55) | Target = neckline minus the head height |
| B-25 | Elliott impulse (1-5) | draw.rs:67 | HAVE | REF(elliott-impulse) | — |
| B-26 | Elliott correction (A-B-C) (0.3.16) | draw.rs:69; CHANGELOG 0.3.16 | HAVE | REF(elliott-correction); first-party elliott-correction | — |
| B-27 | Elliott triangle (A-B-C-D-E) (0.3.16) | draw.rs:71; CHANGELOG 0.3.16 | HAVE | REF(elliott-triangle) only | Depends on the bridge |
| B-28 | Long position | draw.rs:41 | HAVE | REF(long-position); first-party long-position (Alt+Shift+L arms this one) | Sizing: see B-77 |
| B-29 | Short position | draw.rs:42 | HAVE | REF(short-position) | Sizing: see B-77 |
| B-30 | Anchored VWAP | draw.rs:52 | HAVE | jt/drawing-tools/src/anchored-vwap (engine, ±σ band inputs); REF(anchored-vwap) | — |
| B-31 | Fixed range volume profile (up and down volume colours) | draw.rs:53; chart/profile.rs | HAVE | REF(fixed-range-volume-profile) only, computed in the browser from bar volume (`reference/index.ts` `coordinates()`, `volume: bar.volume`) | Depends on the bridge; settings are JSON only |
| B-32 | Anchored volume profile | draw.rs:54 | HAVE | REF(anchored-volume-profile) only | Same as B-31 |
| B-33 | Price range | draw.rs:43 | HAVE | REF(price-range); first-party price-range | — |
| B-34 | Date range (bars, time, volume) | draw.rs:44 | HAVE | REF(date-range) only | Depends on the bridge |
| B-35 | Date and price range | draw.rs:45 | HAVE | REF(date-and-price-range) only | Depends on the bridge |
| B-36 | Rectangle (8 handles) | draw.rs:46; charts-ui.md:77-79 | HAVE | REF(rectangle) | — |
| B-37 | Ellipse | draw.rs:47 | HAVE | REF(ellipse) | — |
| B-38 | Brush | draw.rs:48 | HAVE | REF(brush) | — |
| B-39 | Highlighter (wide, see-through brush) | draw.rs:75 | HAVE | REF(highlighter) (20 px, reference.test.ts:92-106) | Depends on the bridge |
| B-40 | Text | draw.rs:49 | HAVE | REF(text); first-party text | Sizing and turning: see B-81 |
| B-41 | Callout | draw.rs:77 | HAVE | REF(callout) only | Depends on the bridge |
| B-42 | Price label | draw.rs:79 | HAVE | REF(price-label) only | Depends on the bridge |
| B-43 | Arrow mark up | draw.rs:50 | HAVE | REF(arrow-mark-up) only | Depends on the bridge |
| B-44 | Arrow mark down | draw.rs:51 | HAVE | REF(arrow-mark-down) only | Depends on the bridge |
| B-45 | Toolbar groups with flyouts: remember the last tool per group, stars, shortcut labels | shell.rs:1094-1150; draw.rs:83-162 | HAVE | web/shell/drawing-toolbar.tsx:66, 105-220 | (A right-click does not open the flyout; minor) |
| B-46 | Favourite tools: star in the flyout gives a one-click floating bar | favbar.rs:1-10, :133; CHANGELOG 0.3.9 | HAVE | drawing-toolbar.tsx:206-218; web/shell/drawing-favorites.tsx:67-209 | — |
| B-47 | Favourites bar: drag by its handle; lies flat or stands upright | favbar.rs:1-6 | HAVE | drawing-favorites.tsx:124-185 (drag and arrow keys), :201 (vertical) | — |
| B-48 | Favourites bar folds down to its handle | favbar.rs:5, :99-103 | MISSING | searched fold/collapse in drawing-favorites.tsx | Fold or unfold with an animation |
| B-49 | Favourites bar: reorder tools by dragging (drop slot, ghost) | favbar.rs:155, :541 | MISSING | order is the starring order (drawing-favorites.tsx:84-87) | Drag to reorder |
| B-50 | Favourites bar show/hide star on the toolbar (off by default; starring shows it) and 5 seeded defaults | shell.rs:1043-1050; favbar.rs:79; draw.rs:461 | MISSING | the bar shows whenever the list is non-empty (drawing-favorites.tsx:103-109); no seeding | Toolbar toggle and the default favourites |
| B-51 | Floating bars only over charts, never in snapshots; the selected drawing's bar keeps clear of the favourites bar | favbar.rs:165-175; drawbar.rs:1143-1180 | PARTIAL | hidden on heatmap only (drawing-favorites.tsx:105); no collision logic with `.style-bar` | Placement that avoids the style bar; hidden over full-page panels |
| B-52 | Drawings saved per symbol and reloaded on every chart with that symbol | charts-ui.md:143, :240-242; README "saved per symbol" | PARTIAL | per (workspace, instrument) in browser storage (jt/drawing-core/src/persistence.ts:317). Each chart has its own store (web/shell/chart-pane.tsx:758-764). `bindAutosave` writes a chart's whole state (persistence.ts:448-468) | No live sync between two charts of one instrument; the last chart to autosave overwrites the other's edits (data-loss risk) |
| B-53 | Magnet: snap to O/H/L/C | shell.rs:996-1006; draw.rs:3043 | HAVE | jt/drawing-core/src/snapping.ts:26; drawing-toolbar.tsx:426; Ctrl inverts it (controller.ts:292) | — |
| B-54 | "Stay in drawing mode" pencil (= Settings → Drawings → After drawing) | shell.rs:1008-1020; CHANGELOG 0.3.10 | MISSING | `stickyTools` option exists (jt/drawing-core/src/controller.ts:95, :606) but is never passed (chart-pane.tsx:734-757), so tools always drop to the pointer | Toggle and setting |
| B-55 | Lock all drawings (a mode that keeps each drawing's own lock) | shell.rs:1021-1029; dui.rs:353 | PARTIAL | drawing-toolbar.tsx:436-447 sets `locked` on every document | Unlock-all also clears individual locks; not a separate mode |
| B-56 | Hide all drawings (toolbar eye + Ctrl+Alt+H; a mode) | shell.rs:1030-1041; keys.rs:176 | PARTIAL | drawing-toolbar.tsx:449-460; drawing-feature.ts:97-112 write `visible` on every document | Show-all un-hides drawings the user had hidden one by one; not a separate mode |
| B-57 | Remove all drawings (toolbar trash menu, chart right-click "Remove drawings"; undoable) | shell.rs:1051-1078; charts-ui.md:55-60 | MISSING | searched remove all/clear drawings; the chart context menu only feeds trading (web/features/trading/index.ts:154) | Remove-all menu (also "Remove N indicators") |
| B-58 | Select, move by body or handles, Delete, Esc | dui.rs:283-430 | HAVE | controller.ts:226-256, :304-338 | — |
| B-59 | Undo/redo of drawing changes (Ctrl+Z, Ctrl+Y, Ctrl+Shift+Z, buttons) | keys.rs:174-175 | HAVE | drawing-feature.ts:59-73; drawing-toolbar.tsx:400-424; keymap.ts TERMINAL_HOTKEYS `shift+mod+z` | — |
| B-60 | Multi-select with Ctrl/Cmd+click | dui.rs:22-25, :311-318; CHANGELOG 0.3.10 | MISSING | the controller holds one `selectedId` (controller.ts:152); Ctrl inverts the magnet instead (controller.ts:292) | Selection set and toggling (needs a new modifier rule) |
| B-61 | Box-select with Ctrl+drag from an empty spot | dui.rs:319-345 | MISSING | searched box/marquee in controller.ts | Marquee selection |
| B-62 | Drag one of several selected drawings to move them all | dui.rs:346-385 | MISSING | — | Group move as one undo entry |
| B-63 | Bar for several selected: count, one colour for all, lock, delete (one undo) | drawbar.rs:405-458 | MISSING | — | Group style bar |
| B-64 | Selected drawing's floating bar: name, colour, lock, delete | drawbar.rs:21-400 | HAVE | web/shell/drawing-style-bar.tsx:126-396 (also z-order and hide) | — |
| B-65 | Line width and line style controls | drawbar.rs:502-560 | HAVE | drawing-style-bar.tsx:185-225 (selects, not cycle buttons) | — |
| B-66 | Second colour: fill, target/stop zones, VP up/down volume | draw.rs:400-421; drawbar.rs:118-121; CHANGELOG 0.3.10 | PARTIAL | fill is always the stroke colour at 15% (`fillFor`, drawing-style-bar.tsx:66). Fill shows only for first-party documents (:121). REF zone and VP colours are JSON only | Separate second-colour picker for every two-colour tool |
| B-67 | Extend left/right (trend line, arrow); "Extend lines right" (Fib); extend right (regression) | drawbar.rs:160-168, :203-211, :194-199 | PARTIAL | style-bar toggles only when the document has `extend_*` keys (drawing-style-bar.tsx:262-299), and REF documents never do | Toggles for the tools the toolbar offers |
| B-68 | Stats on lines (change, %, bars, time, angle = Info line) | draw.rs:442-444; drawbar.rs:169-171; CHANGELOG 0.3.11 | PARTIAL | separate REF(info-line) tool; `showStats` on other lines is JSON only | Stats toggle on trend line, ray, extended line and arrow |
| B-69 | Price-label toggle on horizontal line/ray and Fibs; Labels toggle on Fib time zone | drawbar.rs:237-245 | PARTIAL | JSON only (`showPriceLabels`, `showLabels`) | Toggle buttons |
| B-70 | Fib levels panel: each level on/off, value, colour, remove, add (1.272, -0.27), reset; the star keeps levels for new Fibs | drawbar.rs:1045-1136; draw.rs:657-750; CHANGELOG 0.3.6 | PARTIAL | JSON `levels` array only (reference-settings.tsx:180-193) | Levels panel UI and "keep for new Fibs" |
| B-71 | Pitchfork style picker: Original, Schiff, Modified Schiff | drawbar.rs:172-184; draw.rs:533 | HAVE | three separate REF kinds (see B-19) | Cannot switch the style of an existing pitchfork (minor) |
| B-72 | Pitchfork levels 0.25–2 with colours and shaded background | drawbar.rs:1048; draw.rs:687-697 | PARTIAL | JSON only | Levels and background panel |
| B-73 | Regression: deviations, Pearson's R, extend right | drawbar.rs:185-202 | HAVE | regression-channel inputs (regression-channel/index.ts:86-100) in the style bar (drawing-style-bar.tsx:227-260) | (Extend right is JSON only) |
| B-74 | Horizontal line/ray price typed in its bar (↑/↓ steps a tick; negatives allowed) | drawbar.rs:246-255, :870-878; CHANGELOG 0.3.12 | PARTIAL | only through Drawing settings → Coordinates on REF tools (reference-settings.tsx:195-233); no tick stepping | Inline price field |
| B-75 | Coordinates panel: price and date/time per point in the chart's time zone; a typed time moves to its bar's open; price-only or time-only fields per tool; greyed while locked | drawbar.rs:880-984; draw.rs:806-858; CHANGELOG 0.3.12 | PARTIAL | reference-settings.tsx:195-233: UTC `datetime-local` and a price for every anchor, REF tools only | Chart time zone, bar-open snapping, per-tool fields, the same for first-party tools |
| B-76 | Position panel: type entry, take profit and stop loss (↑/↓ tick) | drawbar.rs:758-868; CHANGELOG 0.3.11 | PARTIAL | REF stop and target are tick offsets in JSON (`stopLevel`, `profitLevel`); entry through Coordinates | Typed TP/SL fields |
| B-77 | Position sizing from account size, risk (% or amount) and lot: qty, risk and reward amounts | draw.rs:557-620; drawbar.rs:762; README "Plan the trade"; CHANGELOG 0.3.10 | PARTIAL | the library computes qty from `accountSize`/`riskPercent`/`lotSize`/`riskDisplayMode`, JSON only (library defaults 1000/25%/1). The first-party tool (the one hotkeys arm) shows only R:R and % (jt/drawing-core/src/position.ts:63-84) | Sizing panel; the same tool from hotkey and toolbar |
| B-78 | Size box only while selected or hovered; "Always show stats" option | drawbar.rs:262-276; CHANGELOG 0.3.11/0.3.12 | PARTIAL | `positionStats`/`compactStats` JSON only; hover-only display not verified | Option toggle |
| B-79 | Text on lines and boxes (10 tools): along the line; left/middle/right; above/on/below or inside the rectangle; clicking the text selects | draw.rs:623-655, :860-878, :1472-1560; drawbar.rs:602-666; CHANGELOG 0.3.10 | PARTIAL | text typed in Drawing settings → Content (reference-settings.tsx:236-246); placement is JSON (`horzLabelsAlign`/`vertLabelsAlign`); the style-bar text field only appears for text-type tools (drawing-style-bar.tsx:302-322) | Text panel with placement buttons |
| B-80 | Text styling: own text colour, TV sizes, bold, italic (bar and Text panel) | drawbar.rs:124-129, :582-600, :620-635; CHANGELOG 0.3.11 | PARTIAL | JSON only (`textColor`, `fontSize`, `bold`, `italic`) | Controls in the style bar |
| B-81 | Text tool resized by a handle and turned by a knob, snapping level/upright/to trend-line slopes | draw.rs:1407-1460; CHANGELOG 0.3.10 | MISSING | searched angle/rotate in drawing-core and reference (only `trend-angle` has an angle) | Resize and rotate handles with snapping |
| B-82 | Text field in the bar for Text, arrow marks and callout | drawbar.rs:130-136 | HAVE | drawing-style-bar.tsx:302-322 (text, callout, price label…); arrow marks through Settings → Content | — |
| B-83 | "Use this style for new drawings of this kind" (star) | drawbar.rs:306-318; charts-ui.md:9-12 | MISSING | searched drawingDefault/template; tool `defaultStyle()` is fixed | Per-tool user default style |
| B-84 | Settings → Drawings: each tool's default look with a sample; After drawing | settings.rs:921; CHANGELOG 0.3.10 | MISSING | no drawings settings page | Settings page |
| B-85 | Drawing templates: save under a name, apply, delete, Reset to default (exported with the rest) | drawbar.rs:996-1043, :365-393; draw.rs:1115-1145; CHANGELOG 0.3.6 | MISSING | searched template in drawing-core and the style bar | Named per-tool style templates |
| B-86 | Template "Keep text" (off by default; only offered when the drawing has text) | draw.rs:1129-1143; CHANGELOG 0.3.15 | MISSING | — | Needs B-85 |
| B-87 | Visibility on intervals panel: s/m/h/D/W/M each on/off with a from–to range | drawbar.rs:668-745; draw.rs:1001-1115; CHANGELOG 0.3.17 | MISSING | library has `IntervalVisibility`/`isVisibleOnInterval`, but Joseph never calls it (searched isVisibleOnInterval, visible_on, setInterval) | Field in the drawing contract, renderer filter, panel |
| B-88 | Quick picks "Only 4h", "4h and above", "All" | drawbar.rs:725-740; draw.rs:1089-1108; CHANGELOG 0.3.17 | MISSING | — | Needs B-87 |
| B-89 | Off-interval drawings are not drawn, hit or box-selected; the bar lets go; the object tree dims them; the eye lights when restricted | dui.rs:286-294; drawbar.rs:33-41; charts-ui.md:552-561 | MISSING | — | Needs B-87 |
| B-90 | Drawing panels open shut when the drawing is selected again (0.3.16 fix) | drawbar.rs:21-30, :472-479; CHANGELOG 0.3.16 | HAVE | drawing-style-bar.tsx:91 (settings reset per drawing id) | — |
| B-91 | Object tree: drawings with show/hide, lock, remove, select | objects.rs:1-125 | HAVE | web/features/drawing/objects-panel.tsx:99-230 | (Indicators in the same tree belong to another area) |
| B-92 | Lock one drawing (cannot be moved; default cursor) | drawbar.rs:285-290; dui.rs:274-282 | HAVE | drawing-style-bar.tsx:347-364 | — |
| B-93 | Hide one drawing | objects.rs:97-104 | HAVE | drawing-style-bar.tsx:362-378; objects-panel.tsx:177 | — |
| B-94 | Quick measure with Shift+drag (Cross tool); the next click clears it | dui.rs:160-205; README shortcuts | MISSING | Shift only constrains the angle (controller.ts:477) | Shift+drag measure overlay |
| B-95 | Price-scale "+" → "Draw horizontal line at P" (starred style, selected) | app.rs:1497, :2262; charts-ui.md:136-142 | MISSING | searched "horizontal line at" in web/ | "+" menu entry |
| B-96 | Alert lines: active price alerts as lines; drag to move the alert; right-click to edit/delete; colour/width/style | chart/ui.rs:822-830; CHANGELOG 0.3.10 | MISSING | searched alert line/alertLine in web/ and jt/chart-*; standalone price alerts are not implemented (docs/reports/TRADINGVIEW_GAPS_2026_11_26.md:11) | Needs price alerts (alerts area) |
| B-97 | Script-created drawings on the chart: label/line/box/table/polyline/linefill with styles, sizes, alignment, tooltips | series/src/drawings.rs:1-120; CHANGELOG 0.3.17 (points by name) | PARTIAL | web/shell/python-painter.ts:84 (table), :123 (linefill), :230 (polyline), :253-290 (line/box), :345 (label = plain 11 px text) | Label bubbles (`label_up`/`down` and the other styles), size, `textalign`, tooltip; arrow line styles; box border style and extend; width capped at 5 |
| B-98 | A shortcut for every drawing tool (TV defaults), rebindable | draw.rs:229-266; keys.rs:101-110; CHANGELOG 0.2.x | PARTIAL | 40 tool actions in jt/contracts/keymap/default-keymap.json; keymap.ts:441-480 | Eraser, measure and zoom have no command. Elliott correction/triangle and XABCD have no action. Hotkeys arm first-party ids that the toolbar hides (e.g. Alt+T arms `trendline`, not `reference.trend-line`), so the toolbar shows no armed state |
| B-99 | The agent can draw and edit drawings | CHANGELOG 0.3.10/0.3.11 | HAVE | web/shell/mcp-control.tsx:167-230; joseph-market-engine/src/joseph/mcp/terminal.py:36-45 | — |
| B-100 | Drawings in export/import | CHANGELOG 0.2.12 | HAVE | jt/drawing-core/src/persistence.ts:1-25 (workspace export) | (Templates: see B-85) |

Checked but not in OpenTern, so ignored: clone/duplicate a drawing, copy style, z-order (Joseph has z-order), Gann tools, Fib circles/fans, tables and images.

**Counts:** HAVE 56, PARTIAL 21, MISSING 23, N/A 0 (100 rows; 44 tools, 56 features).

### C. Indicators UI, scripting tools, Strategy Report, Strategy Lab, Screener, engine and script runtimes

Path shorthands. OpenTern (`OT`, relative to `the OpenTern checkout`): `app/` = `crates/app/src/`, `eng/` = `crates/engine/src/`, `ser/` = `crates/series/src/`.
Joseph (relative to `the Joseph checkout`): `web/` = `joseph-terminal/apps/web/src/`, `me/` = `joseph-market-engine/src/joseph/`, `ind/` = `crates/indicators/`.
"Default deploy" = `deploy/docker-compose.yml` with the default market image. The Pine language engine is out of scope (other area); rows here cover what surrounds it.

Key finding for the indicator rows: `ind/tests/registry.rs:15-129` holds exactly OpenTern's 102 IDs (diffed against `OT docs/indicators.md`: 0 missing, 0 extra) plus `correlation`. The Next.js Terminal sees them only as `builtin:rust-<id>` when `JOSEPH_SCRIPT_RUST_BUILTINS=true` **and** the engine's `rust` extra is installed (`me/scripts/builtin/rust_indicators.py:11-12`, `docs/OPERATIONS.md:151`: default `false`, "the default image does not include" the extra). By default the Terminal lists 9 Python built-ins (`me/scripts/builtin/indicators/*.py`; DEMO: `joseph-terminal/packages/mock-provider/src/market/demo-scripts.ts`).

| # | Feature | OpenTern evidence | Joseph | Joseph evidence | What is missing |
|---|---|---|---|---|---|
| **Indicators dialog** | | | | | |
| C-01 | Indicators dialog with search | `app/dialogs/indicators.rs:1-4`; README "Keyboard" `/` | HAVE | `web/shell/indicator-library.tsx:436-446` | — |
| C-02 | Category tabs (Moving averages, Bands, Trend, Oscillators, Volatility, Volume) | `app/dialogs/indicators.rs:17-23`; `ser/study.rs` `Category` | HAVE | `web/shell/indicator-library.tsx:515-523` (section filter by catalog category) | Categories only reflect the 9 Python built-ins by default (Rust ones behind flag, see C-29) |
| C-03 | Favourites (star) tab | `app/dialogs/indicators.rs:18` | HAVE | `web/shell/indicator-library.tsx:47-52,579` ("My collection", saved in workspace) | — |
| C-04 | "My scripts" in the dialog (own indicators + strategies by title, searchable, starrable) | CHANGELOG 0.3.9 "Your own scripts in the Indicators dialog" | HAVE | `web/shell/indicator-library.tsx:50,222-230` | — |
| C-05 | Dialog stays open so several indicators can be added | `app/dialogs/indicators.rs:2-3` | HAVE | `web/shell/indicator-library.tsx:617-626` (Add without close) | — |
| C-06 | Long script names cut with "…", whole on hover | CHANGELOG 0.3.16 Fixed | PARTIAL | `web/styles/shell.css:2127-2155` (no ellipsis rule) | Ellipsis + full-name tooltip on entries |
| C-07 | Indicator templates (save the current set of studies and pane split under a name, apply) | `app/shell.rs:838-848`; `app/chart/mod.rs:497,1281` | PARTIAL | `joseph-terminal/packages/terminal-shell/src/templates.ts:51` (chart templates carry studies) | Separate indicator-only template (studies + pane split) that leaves the chart look alone; JSON export/import of indicator templates |
| C-08 | Star an indicator template to keep it in the top bar | README l.64; CHANGELOG 0.1.4 "Starred indicator templates" | MISSING | searched: `indicator template`, `studyTemplate`, top-bar favourites in `web/shell/top-bar.tsx` | Starred template buttons in top bar |
| **Indicator settings dialog** | | | | | |
| C-09 | Inputs tab generated from the declaration, grouped | `app/dialogs/study.rs:1-3`; `app/dialogs/study_inputs.rs` | HAVE | `web/shell/indicator-settings-dialog.tsx:7-14,293-300` | — |
| C-10 | Input presentation: `inline` rows, `tooltip`, `active` (grey out), `display` in legend/Data Window, `confirm` dialog before first run | CHANGELOG 0.3.13 "Pine input settings"; `app/dialogs/study_inputs.rs:45-74`; `app/dialogs/study.rs:107` | PARTIAL | `joseph-market-engine/src/joseph_script/__init__.py:44-61` (group, tooltip only) | inline, active, display, confirm |
| C-11 | Input kinds: time (calendar), timeframe, session, text area, price, numeric choice, symbol picked through symbol search | `app/dialogs/study_inputs.rs` (`InputKind::Time/Timeframe/Session/TextArea/Price/Symbol`); CHANGELOG 0.3.9 "Symbol inputs use the symbol search" | MISSING | `web/shell/indicator-settings-dialog.tsx:412-490` (bool, choice, colour, number, text only) | Those six kinds and their controls |
| C-12 | Number fields step by the script's `step` with ↑/↓; long names wrap | CHANGELOG 0.3.9 "Indicator settings" | PARTIAL | `web/shell/indicator-settings-dialog.tsx:480-490` (text input, `inputMode=decimal`) | Arrow-key stepping |
| C-13 | Indicators on indicators: a Source input can read another study's plot (no loops; restored with the layout) | CHANGELOG 0.3.9; `app/dialogs/study.rs:34-58` | MISSING | `joseph-terminal/packages/contracts/schemas/workspace.schema.json` `StudyState` (no link field) | Source linking for built-ins and scripts |
| C-14 | Style tab, plots: visibility, colour(s), width, plot type (line, step, step with diamonds/breaks, area with breaks, columns…), line style | `app/dialogs/study.rs:300-345`; CHANGELOG 0.3.11 "Pine plots look…" | PARTIAL | `web/shell/indicator-settings-dialog.tsx:348-380` (one colour per plot) | Per-plot visibility, width, plot type, line style, multi-colour plots |
| C-15 | Style tab, levels (hlines): visibility, value, colour, style | `app/dialogs/study.rs:353-375` | MISSING | searched `hline`, `level` in `indicator-settings-dialog.tsx` | Level editing |
| C-16 | Style tab, fills: visibility, colour | `app/dialogs/study.rs:380-395` | MISSING | same | Fill editing |
| C-17 | Style tab: Precision, Labels on price scale, values/inputs in status line | `app/dialogs/study.rs:402-415` | MISSING | `StudyState` has only `visible`, `inputs`, `colors` | Precision, scale labels, status-line toggles |
| C-18 | Visibility tab: show on intervals (seconds…months with ranges) | `app/dialogs/study.rs:200-205` | MISSING | searched `intervals`, `visibility` in study state/dialog | Per-interval visibility |
| C-19 | Changes previewed live on the chart; Cancel restores | `app/dialogs/study.rs:1-3` | MISSING | `web/shell/indicator-settings-dialog.tsx:256-283` (applies on Save only) | Live preview + revert |
| C-20 | Defaults menu: Save as default (per indicator) | `app/dialogs/study.rs:235`; README l.63 "saved defaults" | MISSING | searched `save as default`, `defaults` in `web/shell` | User default inputs/style per indicator |
| C-21 | Reset settings / Restore factory defaults | `app/dialogs/study.rs:224,245` | PARTIAL | `web/shell/indicator-settings-dialog.tsx:286-291,391` | Only factory reset; no "reset to my saved default" |
| **Legend, runtime display** | | | | | |
| C-22 | Script error shown in the study's legend row; a crashing script stops only itself | `OT docs/notes/scripts.md:12-13`; CHANGELOG 0.3.8 "Heavy scripts…" | HAVE | `web/shell/python-studies.tsx:360-367,589-597` | — |
| C-23 | Spinner in the legend row while a script recomputes | CHANGELOG 0.3.8 "Heavy scripts no longer freeze" | MISSING | `web/shell/python-studies.tsx:495-600` | Busy indicator per study |
| C-24 | Legend shows plot values and inputs (per `display`) | CHANGELOG 0.3.11/0.3.13 | PARTIAL | `web/shell/python-studies.tsx:14,495-600` (name, inputs, buttons) | Live plot values in legend |
| C-25 | Data Window lists study values | `OT docs/notes/scripts.md` "Pine plot output metadata" | HAVE | `docs/USER_MANUAL.md:156`; `web/shell/data-window.tsx` | — |
| C-26 | Forming bar recomputed on every tick (built-ins and scripts) | `app/pine_host.rs:1-4`; `OT docs/notes/scripts.md:14-16` | PARTIAL | `web/shell/python-studies.tsx:46,343` (indicators include the open bar, full rerun every 5 s) | Tick-driven incremental update (Rust `Study::checkpoint` exists in `ind/src/lib.rs:5-8` but is not used by the Terminal) |
| C-27 | Interactive time/price input markers: place on add, drag on chart, "Reset points" | CHANGELOG 0.3.13 "Pine input points"; `app/chart/input_markers.rs` | MISSING | searched `interactive`, `input.time`, `input.price` | Whole feature |
| **Built-in indicators** | | | | | |
| C-28 | 102 TradingView built-ins (group), Pine-exact `ta.*` | README l.61-65; `ser/builtins/mod.rs:21-36`; `OT docs/indicators.md` | PARTIAL | `ind/tests/registry.rs:15-129` (all 102 + `correlation`); `me/scripts/builtin/rust_indicators.py:11-12`; `docs/OPERATIONS.md:151` | Registry complete, but not reachable in the default Terminal: needs `JOSEPH_SCRIPT_RUST_BUILTINS=true` + `rust` extra in the image. Ship them on by default, with OT's IDs (not `rust-<id>`), defaults, styles and levels in the settings dialog (C-14..C-17). Rust/Leptos shell lists them (`crates/terminal-app/src/studies.rs:86`) but is not the user UI |
| C-29 | TradingView default inputs, colours, levels, fills kept per built-in | README l.62-63 | PARTIAL | `me/scripts/builtin/rust_indicators.py:440-450,90-135` (inputs, plots, levels, fills published) | Level/fill/plot-style editing in UI (C-14..C-17); behind flag |
| C-30 | Moving averages not in default Terminal: ALMA `alma`, DEMA `dema`, EMA Cross `ema_cross`, HMA `hma`, LSMA `lsma`, MA Cross `ma_cross`, McGinley `mcginley`, KAMA `kama`, Hamming `hamming`, WMA `wma`, SMMA `smma`, TEMA `tema`, VWMA `vwma`, MA Ribbon `ma_ribbon` (14) | `OT docs/indicators.md` table | PARTIAL | `ind/src/families/ma.rs`; flag as C-28 | Reachable only behind flag |
| C-31 | Bands/channels not in default Terminal: BB %B `bbpb`, BandWidth `bbw`, Donchian `dc`, Envelope `env`, Keltner `kc`, MA Channel `ma_channel`, Median `median` (7) | same | HAVE | `ind/src/families/bands.rs`, `wave2/`; on by default since the Rust merge (`JOSEPH_SCRIPT_RUST_BUILTINS` defaults to `true`, images ship the `rust` extra; `docs/scripting/INDICATORS.md`) | — |
| C-32 | Trend not in default Terminal: Aroon, ADX, Choppiness `chop`, DPO, DMI, Ichimoku, Mass Index, Parabolic SAR, Supertrend, TRIX, Vortex, Alligator, Chande Kroll Stop `ckstop`, Chop Zone, Moon Phases, Pivot Points High Low `pivots_hl`, TWAP, Trading Sessions `sessions`, Trend Strength `trend_strength`, Williams Fractals (20) | same | PARTIAL | `ind/src/families/trend.rs`, `wave2/` | Behind flag |
| C-33 | Oscillators not in default Terminal: AO, BOP, Bull Bear Power `bbp`, CMO, CCI, Coppock, EFI, Fisher, KST, MACD, Momentum, PPO, ROC, Stochastic, Stoch RSI, TSI, UO, Williams %R, Connors RSI `crsi`, RCI, RCI Ribbon, RVGI, SMI Ergodic + Oscillator, SMI, Woodies CCI, Majority Rule (27) | same | HAVE | `ind/src/families/osc.rs`, `wave2/`; on by default since the Rust merge (`JOSEPH_SCRIPT_RUST_BUILTINS` defaults to `true`, images ship the `rust` extra; `docs/scripting/INDICATORS.md`) | — |
| C-34 | Volatility not in default Terminal: HV, StdDev, ADR, RVI, Std Error, Std Error Bands, Volatility Stop (7) | same | PARTIAL | `ind/src/families/osc.rs`, `wave2/` | Behind flag |
| C-35 | Volume not in default Terminal: A/D, CMF, EOM, MFI, OBV, PVT, Volume Osc, 24h Volume, Chaikin Osc, Klinger `kvo`, Net Volume (11) | same | PARTIAL | `ind/src/families/volume.rs`, `wave2/` | Behind flag |
| C-36 | SMA, EMA, Bollinger Bands, RSI, ATR | same | HAVE | `me/scripts/builtin/indicators/{sma,ema,bollinger_bands,rsi,atr}.py` | `builtin:ema` seeds with first close, unlike TV/`ind` (`docs/scripting/INDICATORS.md:244-247`) |
| C-37 | VWAP `vwap` | same | HAVE | `me/scripts/builtin/indicators/anchored_vwap.py:78-92` (session/week/month anchor) | — |
| C-38 | Volume `volume` | same | HAVE | chart volume pane (`docs/USER_MANUAL.md:137`) | Not a study with TV inputs (MA, colours) unless flag on |
| C-39 | Pivot Points Standard `pivots_std` (six types, Auto timeframe) | same | PARTIAL | `me/scripts/builtin/indicators/pivot_points.py:4-13,127` (classic floor only) | Fibonacci, Woodie, Classic, DM, Camarilla types unless flag on |
| C-40 | Linear Regression Channel `linreg_channel` (last N bars) | same | PARTIAL | `me/scripts/builtin/indicators/regression_channel.py:116` (anchored by two clicks, `docs/USER_MANUAL.md:133`) | Length-based TV version unless flag on |
| C-41 | Drawn built-ins: Zig Zag, Auto Fib Retracement, Auto Fib Extension | same; `ser/builtins/drawn.rs` | PARTIAL | `ind/src/families/drawn.rs`; drawings mapped in `rust_indicators.py:212-290` | Behind flag |
| C-42 | Volume Profile Visible Range `vpvr`, Visible Average Price `vap` (recompute on scroll/zoom) | `app/chart/profile.rs`; `OT docs/indicators.md` | PARTIAL | `ind/src/families/charted.rs:9-11` (caller must feed visible bars) | Terminal never refeeds the visible range; behind flag |
| C-43 | Session Volume Profile `vpsv` | same | PARTIAL | `ind/src/families/charted.rs` | Behind flag |
| C-44 | Seasonality `seasonality` (own pane/table) | same | PARTIAL | `ind/src/families/charted.rs:7`; table painter `web/shell/python-painter.ts:84` | Behind flag |
| C-45 | Correlation Coefficient (bundled Pine built-in, second symbol, read-only source) | `OT docs/indicators.md` "Bundled Pine built-ins" | PARTIAL | `ind/src/families/cross.rs` correlation; the Rust script-engine path is proven by the `indicator-correlation` guest (crates/script-sdk/guests/indicator-correlation) and the engine test (crates/market-engine/tests/scripts_wasm.rs); `rust_indicators.py` still skips second-symbol built-ins | Catalog entry not delivered: exposing correlation as a second-symbol built-in needs a Python-side decision (the `ta` binding is single-series), so the guest is the example, not a catalog twin |
| C-46 | Licences: MPL-2.0 ports keep file licence + author credit; bundled MPL Pine libraries (`TradingView/ta/9`, `RelativeValue/3`) | README l.365-366; `OT docs/indicators.md` "Community scripts" | PARTIAL | `docs/reports/LICENSING_REPORT.md:12` (MIT, written from definitions); baseline l.55 | No MPL attribution mechanism yet for bundled Pine libraries once Pine is ported |
| **Script Editor** | | | | | |
| C-47 | Script Editor bottom tab laid out as a small IDE | `app/editor.rs:1-7` | PARTIAL | `web/shell/python-editor.tsx:122-560` (form with a `<textarea>`) | IDE layout (explorer, tabs, code view, problems, status bar) |
| C-48 | Explorer of the scripts folder: folders, New folder, New script here, filter | `app/editor.rs:877,1163` | MISSING | `web/shell/python-editor.tsx:285-305` (one `<select>` of saved scripts) | Tree explorer with folders and filter |
| C-49 | Explorer actions: rename (inline), duplicate, delete, delete empty folder, drag into folder, open in file manager | `app/editor.rs:1360-1362`; CHANGELOG 0.3.6/0.3.9 | PARTIAL | `web/shell/python-editor.tsx:480-492` (Archive only; id fixed after save, l.375-379) | Rename, duplicate, move, folders |
| C-50 | Explorer keyboard: arrows, Enter, F2, Delete, Ctrl+C/X/V, type-to-jump | CHANGELOG 0.3.6 "script explorer works from the keyboard" | MISSING | searched `onKeyDown` in `python-editor.tsx` | Whole feature |
| C-51 | Rename/move a script that is on a chart keeps it (inputs, look, saved layouts follow) | CHANGELOG 0.3.10 | MISSING | script id immutable (`python-editor.tsx:375-379`) | Rename with study/layout follow-up |
| C-52 | Open files as tabs; open file marked | `app/editor.rs:1-3`; CHANGELOG 0.3.9 | MISSING | single source field | Tabs |
| C-53 | Syntax highlighting | `OT docs/notes/scripts.md:9-11` | MISSING | `web/shell/python-editor.tsx:404-414` (plain textarea) | Highlighter (Python, Rust, Pine) |
| C-54 | Line numbers, current line, error lines marked | `app/editor.rs:3-4` | MISSING | same | Gutter and marks |
| C-55 | Problems panel; "Line N" errors jump to the line | `app/editor.rs:2369`; `app/editor.rs:5` | PARTIAL | `me/scripts/models.py:879-882` (syntax error text "at line N"); runtime errors have no line (`me/scripts/worker.py:1937-1944`) | Structured diagnostics with line/col, runtime traceback line, click-to-jump |
| C-56 | Output/console shows the script's prints | `app/editor.rs:2369`; `OT docs/notes/scripts.md:11` | MISSING | `me/scripts/worker.py:1929-1931` (stdout discarded) | Bounded print capture returned to the editor |
| C-57 | Save (Ctrl+S) | `OT docs/notes/scripts.md:10` | PARTIAL | `web/shell/python-editor.tsx:466-477` ("Save version") | Ctrl+S shortcut |
| C-58 | Run (Ctrl+Enter): save and add to chart, or update the instance already on it | `app/editor.rs:4,1354` | PARTIAL | `web/shell/python-editor.tsx:520-534`; `web/shell/python-state.ts:76-87` (always adds a new study) | "Update on chart" of the existing study's pinned version; Ctrl+Enter |
| C-59 | Auto-indent, Ctrl+/ comment toggling | `app/editor.rs:5` | MISSING | plain textarea | Editing aids |
| C-60 | Status bar (Ln, on-chart state), Outline of definitions | `app/editor.rs:1440,2492` | MISSING | — | Status bar, outline |
| C-61 | Completions: built-ins with parameters + names in file; Enter/Tab, Esc, Ctrl+Space; quiet in comments/strings | CHANGELOG 0.3.17; `app/complete.rs:1-5` | MISSING | searched `complet` in `web/shell` | Completion engine for Python (`joseph_script` API) and Rust SDK, later Pine |
| C-62 | Debugger: step the script through bars, every variable per bar, changed values highlighted, runtime error on its bar, follow chart crosshair | CHANGELOG 0.3.17; `app/debugger.rs:1-5` | MISSING | searched `debug` in `web/shell`, `me/scripts` | Per-bar variable capture + Debug tab |
| C-63 | Built-ins' source read-only in the explorer, "Make a copy to edit" | `app/editor.rs:1968`; `OT docs/indicators.md` (bundled) | PARTIAL | `web/shell/python-studies.tsx:472-480` (view source); `web/features/strategy/strategy-panel.tsx:733-748` (copy strategies only) | Copy for indicators/alerts/filters; read-only open in editor |
| C-64 | New script from a template per language/kind | `OT docs/notes/scripts.md:7-9` | HAVE | `web/shell/python-editor.tsx:63-70` | — |
| C-65 | Scripts folder on disk; choose its location; open folder | README l.260; CHANGELOG 0.2.10 "Choose where scripts… live" | MISSING | scripts are server-side immutable versions (`docs/scripting/README.md:43`) | Local folder sync (desktop app) or equivalent |
| C-66 | Edit in your own editor; chart reloads on save | README l.260-261; `app/pine_host.rs:3-4` | MISSING | searched `watch`, `mtime` | File watch / sync from an external editor |
| C-67 | Import scripts | CHANGELOG 0.2.11 Export/import | HAVE | `web/shell/indicator-library.tsx:240-277,361`; `docs/scripting/README.md:98-142` | — |
| C-68 | Whole-history runs off the UI thread on spare cores; built-ins over 5,000+ bars too | CHANGELOG 0.3.8, 0.3.17 "Smoother with long histories" | HAVE | server workers `docs/PYTHON_SCRIPTS_AND_MCP.md:44-50` | — |
| **Script languages and runtimes** | | | | | |
| C-69 | Python in its own process with the user's interpreter | README l.256; `crates/script/src/python.rs` | PARTIAL | `docs/PYTHON_SCRIPTS_AND_MCP.md:30-42` (sandboxed Docker runner) | Own scripts need `JOSEPH_SCRIPT_RUNTIME=docker` overlay; off in plain default compose |
| C-70 | Python SDK accepts numpy/pandas; `Bars.df()` | `python/opentern/__init__.py:12-13,190` | MISSING | `docs/PYTHON_SCRIPTS_AND_MCP.md:41-42`; `joseph-market-engine/script-runner/Dockerfile` (stdlib + `joseph_script`) | numpy/pandas in runner image + DataFrame accessor |
| C-71 | Python SDK strategy API: `entry/order/exit/close/close_all` with `limit`, `stop`, `profit`, `loss`, trailing, per-bar `when` series | `python/opentern/__init__.py:261-277` | PARTIAL | `me/scripts/worker.py:1088,1149`; `docs/scripting/STRATEGIES.md:75-82` (market `entry`/`close`) | Limit/stop/exit orders (needs C-104..C-108) |
| C-72 | Python `ta.*` with Pine semantics | `python/opentern/ta.py` | HAVE | `joseph-market-engine/src/joseph_script/ta.py` (Rust-backed) | — |
| C-73 | Python safety: imported Python never auto-runs; one-time warning when a `.py` appears | CHANGELOG 0.2.11, 0.3.3; `app/pywatch.rs:1-5` | HAVE | substitute: own code only in the isolated runner (`docs/PYTHON_SCRIPTS_AND_MCP.md:34-42`); import never executes on host (`docs/scripting/README.md:128-130`) | — |
| C-74 | Luau scripts (embedded, sandboxed) | README l.257; `crates/script/src/luau.rs` | N/A | proposal 決策摘要 (four roles in Rust or Python) | — |
| C-75 | JavaScript / TypeScript (QuickJS) | README l.258; `crates/script/src/js.rs` | N/A | same decision | — |
| C-76 | Rust scripts (Joseph's own language choice) usable from the Terminal | proposal 決策摘要; OT n/a | HAVE | editor offers Rust (web/shell/python-editor.tsx + code-editor.tsx; language `rust`, per-role templates, gated on `rust_enabled`); a build sandbox compiles tenant Rust (crates/script-runner/src/sandbox.rs; crates/market-engine/src/scripts/rust.rs + tenant.rs); `/v1/scripts` accepts it | — (running is gated on the operator sandbox: a writable `JOSEPH_SCRIPT_RUST_DIR` with a `wasm32` toolchain) |
| C-77 | Alerts on a study's plot or a script's `alert()` | README l.133-134 | PARTIAL | `me/scripts/worker.py:475,1059`; `web/features/alerts/alert-manager.tsx:46-80` (Alert-role scripts) | Picking an on-chart indicator plot/alertcondition as alert source (see Alerts area) |
| **Strategy Report** | | | | | |
| C-78 | Report bound to the strategy on the chart, updates as it reruns | `app/strategy.rs:1-4` | PARTIAL | `web/features/strategy/strategy-panel.tsx:398-505` (on-demand run in side panel) | Strategy added to chart drives a live report |
| C-79 | Overview tab (headline metrics + equity chart) | `app/strategy.rs:39-66` | PARTIAL | `web/features/strategy/strategy-panel.tsx:457-468` (6 metrics + sparkline) | TV Overview metric set |
| C-80 | Performance tab (All/Long/Short): net/gross profit & loss, commission, buy & hold, max run-up/drawdown, open P&L, Sharpe, Sortino, PF… | `app/strategy.rs:840-935`; `OT docs/metrics.md:53` | MISSING | searched `profit_factor`, `sharpe`, `sortino`, `buy_and_hold` (no hits) | Whole tab + metric engine (`eng/report.rs`) |
| C-81 | Trades analysis tab (counts, % profitable, avg win/loss, largest, bars in trades; All/Long/Short) | `app/strategy.rs:906`; `OT docs/metrics.md:67` | MISSING | only `trade_count`, `win_rate_pct` (`docs/scripting/STRATEGIES.md:143-145`) | Tab |
| C-82 | Risk/performance ratios tab (Sharpe, Sortino, PF, CAGR, return of max DD, margin efficiency…) | `app/strategy.rs:916-927`; `OT docs/metrics.md:72-95` | MISSING | same search | Tab |
| C-83 | List of trades (Trade #, type, signal, date/time, price, contracts, profit, cum. profit, run-up, drawdown) | `app/strategy.rs:946-953` | PARTIAL | `web/features/strategy/strategy-panel.tsx:469-500` (entry time, side, prices, P&L) | Trade #, entry/exit rows, signals, qty, %, cum. profit, run-up, drawdown |
| C-84 | Properties tab (symbol, timeframe, range, capital, sizing, costs, fill settings) | `app/strategy.rs:1061-1100` | MISSING | — | Tab |
| C-85 | Export List of trades as CSV | README l.75-76; `app/strategy.rs:402` | MISSING | searched `csv` in `web/` (no hits) | CSV export |
| C-86 | Equity chart lines Equity / Buy & hold / Drawdown, toggled from its legend | `app/equity.rs:1-6`; CHANGELOG 0.3.9 | PARTIAL | `web/features/strategy/strategy-panel.tsx:367-392` (equity polyline only) | B&H, drawdown strip, legend toggles |
| C-87 | Equity chart money/percent, linear/log, dates on axis | `app/equity.rs:1-3` | MISSING | same | Units, scale, axis |
| C-88 | Drag to zoom a range with its P&L, drawdown, trades; double-click resets; wheel zoom | `app/equity.rs:2-6` | MISSING | same | Range zoom + stats |
| C-89 | Click equity chart to show that bar on the price chart | `app/equity.rs:3-4,767-845` | MISSING | same | Chart navigation |
| C-90 | "First trade" / "All bars" span switch, remembered | CHANGELOG 0.3.8, 0.3.10; `app/equity.rs:7-12` | MISSING | same | Switch |
| C-91 | Worst drawdown highlighted; tooltip lists trades closed on a bar | `app/equity.rs:5-6`; CHANGELOG 0.3.9 | MISSING | same | Highlight + tooltip |
| C-92 | Equity chart colours set in Strategy settings | `app/dialogs/strategy_props.rs:236` | MISSING | — | Colour settings |
| C-93 | Buy & hold return, strategy outperformance | `app/strategy.rs:840`; CHANGELOG 0.3.10 | MISSING | — | Metric |
| C-94 | Backtest over the chart's whole loaded history | `app/strategy.rs:171` (all chart bars) | PARTIAL | `web/features/strategy/strategy-store.ts:82-85` (50–2,000 closed bars) | Longer ranges |
| C-95 | Entry/exit arrows on the chart with "Long +1" style labels | README l.77 | PARTIAL | `web/shell/python-painter.ts:509-534`; `web/shell/strategy-preview.ts` | Signal name + side + quantity labels |
| C-96 | Execution marks: exits magenta, reversal = one arrow with total qty, signal and qty rows | CHANGELOG 0.3.16 Fixed | MISSING | `web/shell/python-painter.ts:514-531` (green buy / red sell, "Entry/Exit") | Mark scheme |
| C-97 | Mark Style options per script: Trades on chart, Signal labels, Quantity | `app/dialogs/strategy_props.rs:246-251`; `app/chart/mod.rs:398-410` | MISSING | only "Show on chart" toggle (`strategy-panel.tsx:437-446`) | Style options |
| **Strategy Properties** | | | | | |
| C-98 | Properties dialog overriding `strategy(...)`, saved per script, Reset to script values | `app/dialogs/strategy_props.rs:1-7` | MISSING | `web/features/strategy/strategy-store.ts:241-247` (no simulation fields sent) | Dialog + per-script persistence |
| C-99 | Initial capital | `app/dialogs/strategy_props.rs:175` | PARTIAL | `web/shell/python-editor.tsx:158,542-548` (Python editor only); Strategy panel uses server default 10,000 (`me/scripts/models.py:377-379`) | Field in Strategy panel/Properties |
| C-100 | Order size: contracts, cash, % of equity; min qty rounding | `app/dialogs/strategy_props.rs:178`; `eng/broker.rs:19-24,675` | MISSING | quantity chosen in script code only (`docs/scripting/STRATEGIES.md:113-115`) | Default order size types |
| C-101 | Pyramiding | `app/dialogs/strategy_props.rs:194` | MISSING | `crates/script-sdk/src/account.rs:24-25` (single target position) | Multiple same-direction entries |
| C-102 | Commission: % / per contract / per order | `app/dialogs/strategy_props.rs:200`; `eng/broker.rs:26` | PARTIAL | `me/scripts/models.py:380-382` (bps only; editor only) | Per-contract and per-order types; UI in Strategy panel |
| C-103 | Slippage in ticks | `app/dialogs/strategy_props.rs:220` | PARTIAL | `me/scripts/models.py:383-385` (bps; editor only) | Tick slippage; UI |
| C-104 | Margin for longs/shorts, margin calls, liquidation price | `app/dialogs/strategy_props.rs:226`; `eng/broker.rs:519`; `app/strategy.rs:935` | MISSING | cash-only check (`me/scripts/accounting.py:66-76`) | Margin model |
| C-105 | Fill orders on bar close (`process_orders_on_close`) | `app/dialogs/strategy_props.rs:233` | MISSING | next-open only (`crates/script-sdk/src/account.rs:3-7`) | Close fills |
| C-106 | `calc_on_every_tick` (strategy runs on live-bar updates, orders kept) | CHANGELOG 0.3.10 "Live strategy orders…"; `eng/broker.rs` Props | MISSING | closed bars only (`docs/FEATURE_STATUS.md:16`; ADR-0003) | Live-bar evaluation (ADR-0003 allows display, signals only on final bars) |
| C-107 | `calc_on_order_fills` (rerun after each fill, same-bar orders) | CHANGELOG 0.3.9, 0.3.11, 0.3.14 | MISSING | — | Fill recalculation |
| C-108 | Close-calculating strategies wait for the close on live bars | CHANGELOG 0.3.16 Fixed | HAVE | `docs/scripting/STRATEGIES.md:180-186` (newly closed bars only) | — |
| **Broker emulator** | | | | | |
| C-109 | Market orders fill at next bar's open | `eng/broker.rs:3-4` | HAVE | `crates/script-sdk/src/account.rs:3-7`; `me/scripts/accounting.py:50-56` | — |
| C-110 | Limit, stop, stop-limit orders on TV's intrabar path (open → nearer high/low → other → close) | `eng/broker.rs:4-6,216` | MISSING | `docs/scripting/STRATEGIES.md:75-82` | Order types + intrabar path |
| C-111 | Brackets: `strategy.exit` profit/loss/limit/stop, trailing stop, auto-exit in backtest | `eng/broker.rs:258-276`; README l.72 | MISSING | `docs/scripting/STRATEGIES.md:99-110` ("the simulator does not exit by itself") | Simulator-held exits |
| C-112 | OCA groups (cancel / reduce) | `eng/broker.rs:232,278` | MISSING | — | OCA |
| C-113 | Named entries, `close_entries_rule` FIFO/ANY | `eng/broker.rs:68-69` | MISSING | single net position | Lots per entry id |
| C-114 | `strategy.risk.*` (allow_entry_in, max drawdown, intraday loss, halt) | `eng/broker.rs:55,380-395,593` | MISSING | — | Risk rules in backtest |
| C-115 | `backtest_fill_limits_assumption`; limits fill without slippage | `eng/broker.rs:70-72`; CHANGELOG 0.3.7 | MISSING | — | With C-110 |
| **Strategy Lab** | | | | | |
| C-116 | Strategy Lab tab on the chart's strategy | `app/lab.rs:1-9` | MISSING | searched `walk.?forward`, `monte.?carlo`, `optimi[sz]`, `bayesian` across `crates`, `me`, `web` (no hits) | Whole Lab |
| C-117 | Optimizer: Grid (every combination ≤ 50,000) | `eng/quant/optimize.rs:4`; `app/lab.rs:1197` | MISSING | same | Grid |
| C-118 | Optimizer: Random | `eng/quant/optimize.rs:5`; `app/lab.rs:1198` | MISSING | same | Random |
| C-119 | Optimizer: Bayesian (GP + expected improvement, batched) | `eng/quant/gp.rs:1-3`; `eng/quant/optimize.rs:6-8` | MISSING | same | Bayesian |
| C-120 | Objective (net profit, PF, Sharpe, Sortino, % profitable, smallest DD, profit÷DD, CAGR) + fewest-trades floor; inputs to vary with from/to/by | `app/lab.rs:1183,1214`; `OT docs/notes/strategies.md:195-200` | MISSING | same | Objective/ranges UI |
| C-121 | Results list; double-click / Apply best puts inputs on the chart | `app/lab.rs:1414` | MISSING | same | Results + apply |
| C-122 | Parameter heatmap of two inputs, click cell to apply | `app/lab.rs:1400` | MISSING | same | Heatmap (proposal l.312: separate parameter matrix) |
| C-123 | Walk-forward: rolling or anchored IS/OOS windows, stitched OOS equity, efficiency, profitable windows | `eng/quant/walkforward.rs:1-11`; `app/lab.rs:1224` | MISSING | same | Walk-forward |
| C-124 | Monte Carlo: shuffle or bootstrap trades; percentiles, chance of loss/ruin, losing streak, fan chart | `eng/quant/montecarlo.rs:1-8`; `app/lab.rs:1264-1265,1786` | MISSING | same | Monte Carlo |
| C-125 | Portfolio backtest across a watchlist or preset (capital split, combined equity, per-symbol table, correlation) | `eng/quant/portfolio.rs:1-4`; `app/lab.rs:1322` | MISSING | activations take 1–20 instruments but are live, not backtests (`docs/scripting/STRATEGIES.md:172`) | Portfolio backtest |
| C-126 | Export Lab results as CSV and JSON | `eng/quant/export.rs:1-3`; `app/lab.rs:1063-1069` | MISSING | same | Export |
| C-127 | Seeded, deterministic runs | `eng/quant/mod.rs:8,248-254` | MISSING | same | Seed |
| C-128 | Background runs with progress bar and Stop | `app/lab.rs:4-5,1006` | MISSING | same | Job + cancel (proposal l.317 Joseph Job) |
| C-129 | Lab settings persisted (and in Export/Import) | `OT docs/notes/strategies.md:213`; CHANGELOG 0.2.11 | MISSING | same | Persistence |
| **Screener** | | | | | |
| C-130 | Universe: any watchlist or preset list | `app/screener.rs:1,284-286,553` | PARTIAL | `web/features/screener/screener-panel.tsx:211-226` (venue + market type, top N by turnover) | Watchlist and preset universes |
| C-131 | Price, Change %, Volume columns | `app/screener.rs:160-167` | HAVE | `web/features/screener/screener-panel.tsx:651-662` (24h) | — |
| C-132 | Perf 1W / 1M / 6M / 1Y % columns (sortable, filterable) | `app/screener.rs:163-166`; CHANGELOG 0.3.2 "6-month and 1-year" | MISSING | `web/features/screener/screener-panel.tsx:232-242` (snapshot fields only) | Period performance columns |
| C-133 | Rel volume, RSI(14), vs SMA 50/200 %, ATR % columns | `app/screener.rs:168-172` | PARTIAL | `me/scripts/builtin/filters/{relative_volume,rsi,price_vs_ma}.py` (boolean filters, no value columns) | Value columns |
| C-134 | Indicator/script columns: up to 15 boxes, each with its own inputs, named "RSI 7" | CHANGELOG 0.3.12 "Several indicators in the screener"; `app/screener.rs:1004-1018` | MISSING | searched `column` in `screener-panel.tsx` | Plot-value columns |
| C-135 | Search inside each box's indicator list | CHANGELOG 0.3.12 | MISSING | — | List search |
| C-136 | Script column from your own script, with settings (time input calendar) | README l.186-187; CHANGELOG 0.3.13 | PARTIAL | owned Filter scripts as boolean conditions (`screener-panel.tsx:7-11`) | Numeric script plot column |
| C-137 | Filters: above/below a value on any column | `app/screener.rs:245-264` | PARTIAL | `me/scripts/builtin/filters/change.py:17-55` (per-filter operators) | Generic column filters |
| C-138 | Crossed above/below; against another column; within last N (≤ 20) bars; Closed bars | CHANGELOG 0.3.12; `app/screener.rs:2162-2210` | MISSING | searched `cross` in filters | Cross filters |
| C-139 | Sort by any column | `app/screener.rs:484,1263-1309` | MISSING | no sort handler in `screener-panel.tsx:648-700` | Sorting |
| C-140 | Hide columns | CHANGELOG 0.3.12 | MISSING | — | Column chooser |
| C-141 | Click a row to open it on the chart | `app/screener.rs:6` | HAVE | `web/features/screener/screener-panel.tsx:670-680` | — |
| C-142 | Scan retries and cancel | proposal l.313 (`screener.rs`); CHANGELOG 0.3.12 backoff | PARTIAL | `screener-panel.tsx:537-539` (cancel); unavailable/errors listed (l.712-720) | Per-symbol retry |
| C-143 | Long screener draws only rows in view | CHANGELOG 0.3.17 Fixed | PARTIAL | `screener-panel.tsx:377,485` (up to 10,000 rows, not virtualized) | Row virtualization |
| C-144 | Screener setup saved | `app/screener.rs:322-384` | HAVE | `web/features/screener/screener-panel.tsx:75-175` (named presets) | — |

### D. Market data, providers, symbols, calendars and logos

Paths: OpenTern under `the OpenTern checkout`, Joseph under `the Joseph checkout`. "Rust Market" means `crates/market-engine`. The Python Market (`joseph-market-engine`) has no `nse` venue (`domain/instruments.py:21-40`), so any NSE or Yahoo chart works only when the Rust Market serves the Terminal.

| # | Feature | OpenTern evidence | Joseph | Joseph evidence | What is missing |
|---|---|---|---|---|---|
| D-01 | Binance spot: history, live bars, pair list, search | README:139; crates/data/src/binance.rs:1 | PARTIAL | crates/market-feeds/src/binance.rs:1 (spot candles); listings/binance.rs:1-3 (perps only); adapters/binance.py:52 (fapi only); adapters/rust_binance.py:50-60 (spot only for BTCUSDT) | Spot pairs are not in either catalog, so search cannot find them. Python routes spot only for BTCUSDT through the Rust relay. |
| D-02 | Binance USDⓈ-M perpetuals (`.P`) | CHANGELOG 0.3.1; binance.rs:1 | HAVE | adapters/binance.py:6-9,378; listings/binance.rs | — |
| D-03 | Bybit spot | README:139; bybit.rs:1 | HAVE | adapters/bybit.py:4-16 (`S_` spot) | — |
| D-04 | Bybit USDT perpetuals | CHANGELOG 0.3.1; bybit.rs:1 | HAVE | adapters/bybit.py:16; crates/market-feeds/src/bybit.rs:1-4 | — |
| D-05 | OKX spot | README:139; okx.rs:1 | HAVE | adapters/okx.py:8,131; listings/okx.rs:37 | — |
| D-06 | OKX USDT perpetual swaps (volume in base units, book in contracts) | CHANGELOG 0.3.1; okx.rs:1; notes/data.md "Perpetuals" | PARTIAL | crates/market-feeds/src/okx.rs:1-6 (`okx:perp:…-SWAP` candles); okx_book.rs | Not listed in the Python or Rust catalog (`listings/okx.rs:37` is spot only; `okx.py:168` instType=SPOT). There is no snapshot or funding data and no search entry. |
| D-07 | Coinbase spot, live in watchlist about 1/s | README:139; coinbase.rs:1; CHANGELOG 0.2.14 | HAVE | adapters/coinbase.py:135; market-feeds/src/coinbase.rs:1-6, coinbase_ticker.rs | — |
| D-08 | Kraken spot | README:139; kraken.rs:1 | HAVE | adapters/kraken.py:157; market-feeds/src/kraken.rs:1-10 | — |
| D-09 | Hyperliquid main-dex perpetuals: chart, live bars, quotes, DOM | CHANGELOG 0.3.8; hyperliquid.rs:1 | HAVE | adapters/hyperliquid.py; market-feeds/src/hyperliquid.rs:1-12 | Opt-in venue: not in the default `JOSEPH_ENABLED_VENUES` (platform/config.py:29-39). |
| D-10 | Hyperliquid HIP-3 builder-dex perps (gold, oil, forex, index, stock) | README:140-141; notes/data.md "HIP-3" | HAVE | docs/MARKET_DATA_SCOPE.md:32-58; domain/instruments.py:217-240 (alias) | — |
| D-11 | Hyperliquid tick and decimals follow price on every new bar (5 significant figures) | CHANGELOG 0.3.9; notes/data.md "Hyperliquid perpetuals" | PARTIAL | adapters/hyperliquid.py:12-14,253; listings/hyperliquid.rs:121 | The tick is recomputed only when the listing refreshes (5 min), not on each bar. Scale, DOM and orders can lag a price crossing 1, 10 or 1,000. |
| D-12 | Funding rate: Binance perps | CHANGELOG 0.3.1 | HAVE | adapters/binance.py:530-536,658 | — |
| D-13 | Funding rate: Bybit perps | CHANGELOG 0.3.1 | MISSING | bybit.py:147,173 (interval only); base.py:694 (Unsupported); bybit_ticker.rs:120 (`funding: None`) | Bybit funding rate and next funding time. |
| D-14 | Funding rate: OKX perps | CHANGELOG 0.3.1 | MISSING | searched `funding` in okx.py, okx_ticker.rs | OKX funding (needs D-06). |
| D-15 | Funding rate: Hyperliquid, hourly, per HIP-3 dex | CHANGELOG 0.3.8 | HAVE | adapters/hyperliquid.py:96,813-840; MARKET_DATA_SCOPE.md:49-52 | — |
| D-16 | Funding in the chart legend: "Funding +0.0034% 3h 11m", polled each minute | CHANGELOG 0.3.1; notes/data.md "Perpetuals" | PARTIAL | features/market-info/market-info-feature.tsx:382-386,452; watchlist/columns.ts:57 | Shown only in the Market panel and the watchlist column (8h-normalized). Not in the chart legend, and no countdown to the next payment even though `next_funding_ms` exists (domain/market.py:340). |
| D-17 | Tokenized stocks on exchanges (Bybit xStocks, Binance bStocks) | CHANGELOG 0.3.16 | PARTIAL | MARKET_DATA_SCOPE.md:18 (tokenized assets keep exchange identity); public_venue.py:12-16 | Bybit spot tokens are listed. Binance bStocks are spot pairs, which are unlisted (D-01). |
| D-18 | Delisted pair moves to the same coin on another exchange (watchlists, charts, price alerts, with a note) | CHANGELOG 0.3.1; hub.rs:724 `successor` | MISSING | searched successor, delist, replaced in market_data and terminal | Successor resolution and a "pair moved" note. |
| D-19 | New coins searchable the day they list (daily lists, lookup on a miss) | CHANGELOG 0.2.7; lists.rs:47 | HAVE | crates/market-engine/src/catalog.rs:2-36 (5-min refresh); registry.py:81 | — |
| D-20 | Host fallbacks: Binance vision mirror ↔ main hosts, OKX app/my hosts, Yahoo query1/query2 | notes/data.md "Binance gotcha", "OKX gotcha"; CHANGELOG 0.3.0 | PARTIAL | yahoo/client.rs:5-10,68-84 (both hosts); binance.rs:57-58 (mirror only) | No fallback from Binance's mirror to its main hosts, and no OKX alternate hosts. |
| D-21 | Live order books per venue (Binance spot/perp, Bybit, OKX, Coinbase, Kraken, Hyperliquid), data side | crates/data/src/book/venues.rs:1-21; book/mod.rs | HAVE | market-feeds/src/{binance,bybit,okx,coinbase,kraken}_book.rs, hyperliquid.rs:1; adapters/depth/*.py | The Order-flow UI is covered by another area. |
| D-22 | US stocks and ETFs keyless and delayed (Yahoo by default) | README:148-149 | PARTIAL | yahoo/mod.rs:1-46; yahoo/symbols.rs:49-65; MARKET_DATA_SCOPE.md:23,75-104 | Opt-in and off by default (maintainer decision 2026-12-05, MARKET_DATA_SCOPE.md:77). Charts come only through the Rust Market; the Python Market chart path still needs Alpaca (MARKET_DATA_SCOPE.md:101-104). |
| D-23 | US stocks live with your own Alpaca key (IEX or SIP) | README:149; alpaca.rs:1-7 | HAVE | adapters/alpaca.py:25-28,195-197; market-feeds/src/alpaca.rs | — |
| D-24 | Alpaca pre-market and after-hours bars when EXT is on | CHANGELOG 0.3.10; alpaca.rs:4-7 | MISSING | MARKET_DATA_SCOPE.md "Regular-session charts ignore out-of-session trades" | Extended-session bars from Alpaca. |
| D-25 | EXT button and Chart settings → Symbol → Session (pre/after hours, "Apply to all charts"); Yahoo stray-print trimming | CHANGELOG 0.2.5, 0.3.10; yahoo.rs:225 `trim_bad_prints`; calendar `us_extended` | MISSING | searched extended, pre-market, prepost in terminal/contracts | Extended-hours session mode in contracts, feeds (Yahoo `includePrePost`, Alpaca, IBKR) and chart, plus cleanup of stray prints. |
| D-26 | Pre/after-hours price in the legend (sun/moon) and its own price label and dotted line | CHANGELOG 0.2.12; notes/data.md "Pre-market and after hours" | MISSING | searched same | Extended quote, legend icon and scale label. |
| D-27 | Indian NSE stocks via Yahoo (delayed) | README:150 | PARTIAL | yahoo/symbols.rs:58-60 (`.NS`); market-core calendar.rs:86 (XNSE); contracts sessions.ts:107,150 | Opt-in, Rust Market only. The picker has no India group: `marketGroupOf` puts XNSE instruments under "Crypto" (markets.ts:87-97; GROUP_VENUES:53 has no `nse`). |
| D-28 | Indian BSE stocks via Yahoo, with a notice that daily history is one bar and a pointer to the NSE listing | README:150; CHANGELOG 0.2.12 | MISSING | yahoo/symbols.rs:58-63 (NSE only) | BSE venue and `.BO` mapping, plus the data-gap notice. |
| D-29 | Upstox (NSE/BSE): v3 history and intraday candles, quotes polled every second, instrument-list download | README:150; upstox.rs:1-6 | PARTIAL | market-feeds/src/upstox.rs:2 (NIFTY 500 overview board only) | Chart history and live bars from Upstox, BSE support, instrument mapping, and an "expired token, paste a new one" message. |
| D-30 | OANDA v20 forex and CFDs: REST candles and HTTP pricing stream, practice/live hosts | README:149; oanda.rs:1-4 | MISSING | searched oanda in crates, market_data, terminal | The whole OANDA provider. |
| D-31 | OANDA account instruments in search, fetched daily and on key change; `HK33HKD`-style CFDs (CHANGELOG 0.3.17) | CHANGELOG 0.3.17; notes/data.md "OANDA in search" | MISSING | searched oanda | Instrument list and classification (forex, metal, index/commodity/crypto CFD). |
| D-32 | OANDA spot commodities in search; rows tagged "futures" or "spot" | CHANGELOG 0.3.1 | MISSING | searched oanda | See D-37 for Deriv's partial stand-in. |
| D-33 | Interactive Brokers market data (Client Portal gateway): history and 1 s snapshots | README:149; ibkr.rs:1-11 | MISSING | IBKR exists only as an execution broker (crates/execution-brokers; features/portfolio/accounts-view.tsx) | IBKR as a market-data provider. |
| D-34 | IBKR stocks outside the US: `IBKR:VOD.LSE` search with name, exchange, currency and hours; chart opens the chosen listing (CHANGELOG 0.3.17) | CHANGELOG 0.3.17; ibkr.rs:6-9 | MISSING | searched IBKR in market_data | Contract search and per-listing calendars. |
| D-35 | IBKR EXT (`outside_rth`) and US hours and holidays for IBKR symbols | CHANGELOG 0.3.10 | MISSING | — | Depends on D-33 and D-25. |
| D-36 | Forex pairs, 5 decimals (3 for yen pairs) | CHANGELOG 0.3.9; README:148 | HAVE | adapters/deriv_ws.py:72; market-feeds/src/deriv.rs:1-30 (Deriv `frx…` reference quotes, no volume) | Source differs (Deriv reference prices, not Yahoo). |
| D-37 | Spot metals and commodities (gold, silver, platinum, palladium, copper, WTI, Brent, natural gas, grains, sugar) | CHANGELOG 0.3.1; notes/data.md "Commodities" | PARTIAL | deriv_ws.py:73 (Deriv `commodities` → RWA); Hyperliquid HIP-3 gold/oil perps | Only what Deriv lists (metals and some energy, as reference quotes). No copper, grains or softs. |
| D-38 | Commodity continuous futures (GC1!, SI1!, PL1!, PA1!, HG1!, CL1!, BRN1!, NG1!, RB1!, HO1!, ZW1!, ZC1!, ZS1!, KC1!, SB1!, CC1!, CT1!, LE1!), "Delayed 10 min", daily close = settlement | CHANGELOG 0.3.1; core/src/model.rs `commodities()` | MISSING | searched `1!`, futures in market_data | MISSING. Futures were deferred by maintainer decision 2026-11-23. |
| D-39 | US stock index futures ES1!, NQ1!, YM1!, RTY1! under a Futures tab with the index's badge (CHANGELOG 0.3.15) | CHANGELOG 0.3.15; model.rs:340-360 | MISSING | searched ES1, E-mini | MISSING. Futures were deferred by maintainer decision 2026-11-23. |
| D-40 | 30-Day Fed Funds Futures ZQ1! | CHANGELOG 0.3.8 | MISSING | searched ZQ | MISSING. Futures were deferred by maintainer decision 2026-11-23. |
| D-41 | Delay labels on delayed sources | CHANGELOG 0.3.1; hub.rs:790 | HAVE | shell/markets.ts:202-230 (`delayLabel`, `venueAccess`); instrument-selector.tsx:277; Yahoo `DELAYED` feed state | — |
| D-42 | US indices: S&P 500, Nasdaq 100, Nasdaq Composite, Dow, Russell 2000 | README:142; core/src/model.rs:366-385 | PARTIAL | Deriv OTC reference indices (deriv.rs:1213 `OTC_DJI`; deriv_ws.py:74) | Deriv OTC broker reference prices only, not official index levels. No Composite or Russell. No `^GSPC`-style Yahoo tickers (yahoo/symbols.rs:63). |
| D-43 | Indian indices: Nifty 50, Nifty Bank, Sensex | CHANGELOG 0.3.1; model.rs:386-389 | MISSING | searched NSEI, NIFTY index tickers | Index instruments on XNSE. |
| D-44 | European indices: FTSE 100, DAX, CAC 40, Euro Stoxx 50, SMI | README:142-143; model.rs:390-395 | PARTIAL | Deriv OTC reference indices where listed | No official levels, exchange calendars (D-72..D-76) or flags. |
| D-45 | Asia-Pacific indices: Nikkei 225, Hang Seng, SSE Composite, KOSPI, Taiwan Weighted, Straits Times, ASX 200 | README:142-143; model.rs:396-410 | PARTIAL | Deriv OTC (Japan 225, HK 50, Australia 200) where listed; searched TAIEX | Official levels. SSE, KOSPI, TAIEX and STI are missing entirely, even though Joseph has TWSE. |
| D-46 | Americas ex-US indices: S&P/TSX Composite, Ibovespa | README:143; model.rs:411-420 | MISSING | searched GSPTSE, BVSP | Both indices. |
| D-47 | US Treasury yields 3M, 5Y, 10Y, 30Y (intraday, delayed) | CHANGELOG 0.3.1; model.rs `TVC:US10Y` | PARTIAL | adapters/treasury.py; market-feeds/src/treasury.rs; fred.rs:43-56 | Joseph has official daily par yields and FRED daily series. No intraday yield bars. |
| D-48 | VIX and VXN | CHANGELOG 0.3.1; README:144 | MISSING | searched VIX | — |
| D-49 | India VIX (found by "NSE VIX") | README:144 | MISSING | searched INDIAVIX | — |
| D-50 | MOVE bond-volatility index | README:144 | MISSING | searched MOVE | — |
| D-51 | U.S. Dollar Index (DXY) | README:144 | MISSING | searched DXY (only ccxt.py, unrelated) | — |
| D-52 | NY Fed EFFR daily since July 2000: target band behind it, "Target x–y%" in the legend, change in bp, step line, NY Fed notice, polled after 9:05/14:35 NY | README:145-147; CHANGELOG 0.3.8; crates/data/src/nyfed.rs:127,188,238 | MISSING | fred.rs:43-56 (no EFFR or target series); searched effr, newyorkfed | Keyless NY Fed source (or FRED EFFR/DFEDTARU/DFEDTARL), target-band overlay, "Daily" tag, and the poll cadence. |
| D-53 | B3 Brazil: stocks, units, FIIs, ETFs, BDRs, odd lot (`BMFBOVESPA:PETR4`, Yahoo `.SA`, 15 min late) | CHANGELOG 0.3.10; core/src/b3.rs | MISSING | searched BMFBOVESPA, .SA | B3 venue, mapping and calendar (D-84). |
| D-54 | Bundled B3 list (~140) from `scripts/b3-symbols.py`; typing `BMFBOVESPA:` asks Yahoo for exact listings | core/src/b3_list.rs; yahoo.rs:711 | MISSING | searched b3 | List, generator script and lookup. |
| D-55 | Yahoo split partial-adjustment fix (TRENT, CONCOR, GPIL, MOTILALOFS) (CHANGELOG 0.3.15) | CHANGELOG 0.3.15; yahoo.rs:472,531 | HAVE | crates/market-feeds/src/yahoo/corporate.rs; yahoo/mod.rs:40-46 | Rust Yahoo only, opt-in. |
| D-56 | Cached prices refreshed when the source re-adjusts for a split | CHANGELOG 0.2.7; notes/data.md "Splits in cached prices" | HAVE | MARKET_DATA_SCOPE.md:221-290 (adjustment epochs); market_data/app/service.py:108 | — |
| D-57 | Dividend and split markers (D/S) on the chart, with hover details ("Split or bonus" on NSE/BSE) | README:157-159; yahoo.rs:384,571 | MISSING | searched dividend, split markers in terminal (only a price-basis badge, chart-pane.tsx:1073-1082) | Corporate-events API and chart markers. |
| D-58 | ADJ toggle (dividend back-adjustment), saved per chart | notes/data.md "Corporate actions" | PARTIAL | chart-pane.tsx:1073-1082 (RAW/SPLIT/ALL basis badge); `JOSEPH_FUGLE_ADJUSTED_DAILY` (operator) | No per-chart user toggle. Dividend adjustment exists only where the provider supplies it (Fugle). |
| D-59 | Earnings "E" markers with reported and expected EPS | CHANGELOG 0.2.5; crates/data/src/earnings.rs | MISSING | searched earnings in market_data and crates | Earnings source and markers. |
| D-60 | Yahoo throttle: shared 2-min pause that doubles, gentle resume, "Yahoo is limiting requests" | CHANGELOG 0.3.12 | HAVE | yahoo/client.rs:5-10,121-126,359 | — |
| D-61 | Yahoo poll pace: 10 s while the market trades (from 5 min before open to 5 min after close), 5 min while shut | CHANGELOG 0.3.12; yahoo.rs:35 | PARTIAL | yahoo/mod.rs:84-86 (15 s open, 300 s closed) | 15 s instead of 10 s. The 5-minute margin around open and close was not verified. |
| D-62 | Yahoo 1m forming bar follows each poll ("now" point folded in) | CHANGELOG 0.3.12; yahoo.rs:256 | MISSING | yahoo/mod.rs:32-33 (now point dropped) | Fold the now point into the forming bar. |
| D-63 | Muhurat and special Saturday NSE sessions: in the calendar, bars built from the quote for sessions Yahoo skips, "session not on chart" notice | CHANGELOG 0.2.11, 0.2.12; core/src/calendar.rs:6 (`NSE_SPECIAL`); yahoo.rs:810,865 | MISSING | market-core calendar.rs:85 ("Muhurat … not modeled"); BASELINE:99 "Open: Muhurat sessions" | Special-session table, bars built from the quote, notice. |
| D-64 | Hour bars from an hourly base (12h from 1h, 2 years) | CHANGELOG 0.3.10 | HAVE | yahoo/mod.rs:23-29 | — |
| D-65 | Any interval through resampling (7m, 45m, 2h, 2D, 5D, 3M, 6M, 12M) | README:29; crates/data/src/resample.rs | PARTIAL | MARKET_DATA_SCOPE.md:119-126 (fixed list, no custom periods) | Arbitrary custom periods and multi-day or quarterly bars. Cross-ref Charts area. |
| D-66 | Formula symbols (`BTCUSDT/ETHUSDT`) with legs aligned on time | README:31; crates/data/src/expr.rs | MISSING | searched formula in shell and market_data | Analysis-series API (proposal third batch). Cross-ref Charts area. |
| D-67 | Calendar: US (NYSE/Nasdaq) holidays and early closes | README:157; calendar.rs | HAVE | market-core/src/calendar.rs:55-56,885-905; domain/sessions.py:834-878 | — |
| D-68 | Calendar: India (NSE/BSE) | README:157 | PARTIAL | calendar.rs:86-99; calendar_data/xnse.json (dates observed through 2026-12-04) | Rust only (Python answers 404, api/calendars.rs:9-10). No announced future holidays, special sessions or BSE. |
| D-69 | Calendar: London | README:157-158; calendar.rs:35 | MISSING | calendar.rs:276-279 (XTAI, XNYS, USBOND, XNSE only) | — |
| D-70 | Calendar: Frankfurt | same; calendar.rs:36 | MISSING | same | — |
| D-71 | Calendar: Paris | same; calendar.rs:37 | MISSING | same | — |
| D-72 | Calendar: Zurich | same; calendar.rs:38 | MISSING | same | — |
| D-73 | Calendar: Tokyo (with lunch) | same; calendar.rs:34 | MISSING | same | — |
| D-74 | Calendar: Hong Kong (lunch, lunar holidays) | same; calendar.rs:39 | MISSING | same | — |
| D-75 | Calendar: Shanghai | same; calendar.rs:40 | MISSING | same | — |
| D-76 | Calendar: Seoul | same; calendar.rs:41 | MISSING | same | — |
| D-77 | Calendar: Taipei | same; calendar.rs:42 | HAVE | calendar.rs:69 (XTAI) | — |
| D-78 | Calendar: Singapore (noon half days) | same; calendar.rs:43 | MISSING | same | — |
| D-79 | Calendar: Sydney | same; calendar.rs:44 | MISSING | same | — |
| D-80 | Calendar: Toronto | same; calendar.rs:45 | MISSING | same | — |
| D-81 | Calendar: São Paulo (hours follow US DST) | same; calendar.rs:46; notes/data.md "B3" | MISSING | same | — |
| D-82 | Lunch breaks inside sessions | CHANGELOG 0.3.1; calendar.rs:90-112 | MISSING | market-core calendar.rs (single open and close per day) | Break-aware sessions and bars. |
| D-83 | Half days and early closes for every exchange | CHANGELOG 0.3.4 | PARTIAL | XNYS only (calendar.rs:349,402) | Non-US early closes (needs D-69..D-81). |
| D-84 | Holiday names and each market's Holidays list, grouped by region and folded | CHANGELOG 0.3.4, 0.2.2; venue_days.rs | MISSING | market-status.tsx:120 ("… holiday today", no name) | Named holidays and a list view. |
| D-85 | Holiday generator: `scripts/exchange-holidays.py` (exchange_calendars, rule-based to 2031, `EXTRA_HOLIDAYS`) | scripts/exchange-holidays.py; core/src/venue_days.rs | PARTIAL | tools/generate_xnse_calendar.py (past observed days only); calendar_data/*.json | Forward-looking generator for the 13 extra exchanges. |
| D-86 | Market open/closed dot with next open | notes/data.md "calendar" | HAVE | shell/market-status.tsx:93-137; USER_MANUAL.md:112 | — |
| D-87 | Economic calendar: rate decisions (Fed, RBI, ECB, BoE, BoJ) (CHANGELOG 0.3.16) | CHANGELOG 0.3.16; core/src/economy.rs:1-22 | MISSING | searched economic, FOMC in terminal and market | Bundled schedule and Calendar widget. |
| D-88 | Economic calendar: US CPI, jobs, GDP, PCE | CHANGELOG 0.3.16; economy.rs | MISSING | same | — |
| D-89 | Calendar view: Today / This week / Later in the chart's time zone, countdown to the next release, market picker, with holidays, early closes and special sessions | CHANGELOG 0.3.16 | MISSING | same | Calendar widget. |
| D-90 | Per-stock view of dividends, splits and earnings (D, S, E), next earnings first | CHANGELOG 0.3.16 | MISSING | same | Needs D-57 and D-59. |
| D-91 | Search by ticker | README:152-153 | HAVE | market_data/app/registry.py:261-330; shell/markets.ts:161-190 | — |
| D-92 | Search by company name | README:153 | HAVE | markets.ts:182-186; instrument-selector.tsx:52-60 (US, TW, Treasury names, Chinese too) | — |
| D-93 | Search by coin name ("bitcoin", "solana") | CHANGELOG 0.3.4; notes/data.md `feeds::COINS` | MISSING | crypto listings carry no names (binance.py, okx.py…) | Coin-name table. |
| D-94 | Words in any order; spaces and punctuation ignored ("NSE VIX", "SP500", "NSE: VIX") | CHANGELOG 0.3.3; hub.rs:1904 | MISSING | registry.py:313-320 and markets.ts:170-188 (single substring) | Tokenized, order-free matching. |
| D-95 | Typo tolerance (1 edit, 2 from 7 letters: "RELAINCE") | CHANGELOG 0.3.4; hub.rs:1839 | MISSING | same | Edit-distance rank. |
| D-96 | Accent-insensitive ("ITAUSA" finds "Itaúsa") | notes/data.md "B3" | MISSING | same | — |
| D-97 | Price and today's change on each result | CHANGELOG 0.3.4 | MISSING | instrument-selector.tsx:225-310 (no quote) | Batch quote for the top rows. |
| D-98 | Star (or Shift+Enter) adds to or removes from the open watchlist without leaving search | CHANGELOG 0.3.4; dialogs/symbol.rs:186 | MISSING | instrument-selector.tsx (no star, no key handler) | — |
| D-99 | Kind tabs, with Tab and Shift+Tab to switch | CHANGELOG 0.3.4; symbol.rs:197 | PARTIAL | instrument-selector.tsx:455-480 (group tabs) | No Tab or Shift+Tab switching. No Futures, Indices, Forex or India tabs. |
| D-100 | Recent picks per tab with an empty query (starter list at first) | CHANGELOG 0.3.0; symbol.rs:307-330 | MISSING | instrument-selector.tsx | Recents store. |
| D-101 | Your symbols first (watchlists, recent) and the matched part highlighted | CHANGELOG 0.3.4 | MISSING | rankInstruments (instrument-selector.tsx:134-170) | — |
| D-102 | `EXCHANGE:` prefix lists that exchange, biggest coins first | CHANGELOG 0.3.8; hub.rs:2004 | PARTIAL | instrument-selector.tsx:483-500 (venue dropdown); registry.py:330-345 (sorted by status, native ID) | No prefix syntax, no size ordering. |
| D-103 | Answers as you type: known symbols at once, slow sources join later | CHANGELOG 0.3.0 | HAVE | registry.py:261-305 (interactive 1 s); instrument-selector.tsx:345-390 | — |
| D-104 | Keyboard: arrow keys and Enter take the highlighted row (Enter waits up to 1 s) | notes/data.md "Symbol search" | MISSING | instrument-selector.tsx (no onKeyDown) | Keyboard navigation. |
| D-105 | A US company in the results brings its Hyperliquid perps right after it ("tesla" → TSLA perps) | notes/data.md "HIP-3"; hub.rs:1978 | MISSING | registry.py search | Underlying linking. |
| D-106 | Coin logos (web3icons, cryptocurrency-icons; per-thousand coins like 1000SATS) | README:43; CHANGELOG 0.3.1, 0.3.16; app/src/logos.rs | MISSING | searched logo (heatmap letter badge only: shell/heatmap/render.ts:43-87) | Logo assets, licensing, rendering in search, watchlist and legend. |
| D-107 | Company logos (logoapi.sh, bundled Indian companies), cached on disk, bundled shown at once | CHANGELOG 0.3.1, 0.3.2; logos_bundled.rs | MISSING | same | Logo fetch service and cache. |
| D-108 | Commodity icons (`scripts/make-commodity-icons.py`), country flags for indices, yields and DXY, index badges | notes/data.md "Indices and rates"; scripts/make-commodity-icons.py | MISSING | same | — |
| D-109 | Tokenized stocks show the company logo; HIP-3 stand-ins (gold picture, FX flags); HYPE logo (CHANGELOG 0.3.16) | CHANGELOG 0.3.16 | MISSING | same | Depends on D-106 and D-107. |
| D-110 | Settings → Data providers: enter keys (Alpaca and SIP, OANDA account and live, Upstox, IBKR URL) | app/src/dialogs/providers.rs:1 | PARTIAL | market-feeds/src/credentials.rs:1-7 (env or secret file, operator); accounts-view.tsx:13-14 (broker keys "never in the browser") | No in-app key entry. Keys are per deployment, not per user. Possibly N/A if the maintainer confirms the "never in the browser" policy for data keys. |
| D-111 | Key check on page open and after Save: key refused, can't reach, IBKR gateway not running or logged in, Upstox expired (CHANGELOG 0.3.17) | CHANGELOG 0.3.17; crates/data/src/check.rs:22 | PARTIAL | data-health-feature.tsx:36-41 ("No API key" or unavailable); fred.rs:250 ("FRED rejected …") | No proactive validation. Errors show only when a request fails. |
| D-112 | Saving a key fetches its symbols right away (CHANGELOG 0.3.17) | CHANGELOG 0.3.17; hub.rs:1937,2225 | MISSING | catalog.rs (fixed 5-min rounds) | Depends on D-110. |
| D-113 | Provider keys in the OS keychain | core/src/secrets.rs:1; creds.rs:1 | PARTIAL | terminal-desktop/src/keychain.rs:2-8 (session tokens only); credentials.rs (server secret files) | Data keys are not in a keychain or vault. |
| D-114 | Typed proxy (`http://`, `socks5://`, password in keychain) for prices, history, streams, logos, alerts and update check (CHANGELOG 0.3.16) | CHANGELOG 0.3.16; core/src/net.rs:12,60-67,148 | MISSING | searched proxy, socks in market-feeds/http.rs, ws.rs, adapters/http.py, ws.py | Proxy setting and dialing. reqwest has no `socks` feature (Cargo.toml:48); tokio-tungstenite has no proxy dial. |
| D-115 | Use the computer's proxy (env, macOS scutil, GNOME, Windows registry), go direct while it doesn't answer | CHANGELOG 0.3.16; net.rs:148 | MISSING | — | Only an implicit `HTTP(S)_PROXY` env for REST clients (httpx and reqwest defaults); no WebSocket proxy, detection or fallback. |
| D-116 | Red notice when the proxy stops answering (CHANGELOG 0.3.16) | CHANGELOG 0.3.16; app/src/proxywatch.rs:1 | MISSING | — | — |
| D-117 | Agent CLIs reach the network through a local relay (SOCKS works, password hidden) (CHANGELOG 0.3.16) | CHANGELOG 0.3.16; core/src/relay.rs | MISSING | terminal-desktop agent bridge (cleared env, no proxy) | Cross-ref Agent area. |
| D-118 | Live streams survive sleep or network change: ping quiet sockets, reconnect within about 1 min | CHANGELOG 0.2.12 | HAVE | adapters/ws.py:167-168; contracts/client/stream.ts:259 (resume with `last_sequence`) | — |
| D-119 | Stale prices are flagged, not hidden | notes/data.md "Robustness pass" | HAVE | shell/feed-status.ts; MARKET_DATA_SCOPE.md "Closed-market display" | — |
| D-120 | Bar cache on disk (fast reopen) | crates/data/src/cache.rs:1 | HAVE | crates/market-store/src/lib.rs:1-10 (SQLite/PG candle cache, Rust Market); shell/series-cache.ts (last 12 series) | Python Market keeps candles in memory (candle_store.py:3). |
| D-121 | Cache integrity check, size shown and Clear in Settings → General | cache.rs:98,114 | MISSING | — | No user-visible cache control (server cache). |
| D-122 | History paging and scroll-back | README:29; notes/data.md "How data flows" | HAVE | shell/chart-pane.tsx:434-470 | — |
| D-123 | `--demo` made-up prices without network | crates/data/src/demo.rs:1 | HAVE | packages/mock-provider/src/market/demo-market-client.ts; crates/market-engine/src/demo.rs; `JOSEPH_DEMO_ONLY` | — |
| D-124 | Fuzzing every provider reply parser | crates/data/src/fuzz.rs:1; core/src/fuzzing.rs | PARTIAL | hypothesis in tests/unit/market_data/test_candle_rules.py and test_books_and_health.py | No fuzzing of venue reply parsers (Rust or Python). |

### E. Market overview, market/index charts, custom indices, Seasonality, watchlists and right-hand widgets

OpenTern paths are relative to `the OpenTern checkout`; Joseph paths are relative to `the Joseph checkout`. "Next.js" means the user-facing Terminal (`joseph-terminal/apps/web`). "Rust shell" means `crates/terminal-app`, which users do not see yet.

| # | Feature | OpenTern evidence | Joseph | Joseph evidence | What is missing |
|---|---|---|---|---|---|
| E-01 | Market overview replaces the charts and the bottom panel; top-bar toggle button | crates/app/src/overview.rs:1-6; README "Market overview"; CHANGELOG 0.2.7 | HAVE | joseph-terminal/apps/web/src/shell/terminal-app.tsx:194-208; src/styles/shell.css:131-135; shell/top-bar.tsx:220 | — |
| E-02 | `Alt M` toggles the overview | README Keyboard; CHANGELOG 0.2.7 | HAVE | joseph-terminal/packages/contracts/keymap/default-keymap.json:474-478; features/shell/market-overview.ts:86-94 | — |
| E-03 | Market picked from a dropdown; new top-bar icon | CHANGELOG 0.3.16; overview.rs:632-655 | HAVE | shell/heatmap/toolbar.tsx:93-150 (Data set select) | — |
| E-04 | S&P 500 board | crates/data/src/overview.rs:5-8 | HAVE | joseph-market-engine/src/joseph/market_data/app/heatmap_catalog.py:156; app/heatmap_us.py:1-18 | Needs Alpaca keys or `JOSEPH_YAHOO_ENABLED` for 1W–1Y returns (docs/HEATMAPS.md:90-93) |
| E-05 | NIFTY 500 board | data/src/overview.rs:9-11 | PARTIAL | heatmap_catalog.py:174; app/heatmap_nifty.py:1-9,70-79 | Needs Upstox files or the Yahoo opt-in. Every tile has `chart_unavailable_reason`, so a click never opens a chart (see E-11) |
| E-06 | Top 150 coins ranked by Binance 24h volume | CHANGELOG 0.3.1; data/src/overview.rs:12-14 | HAVE | heatmap_catalog.py:103-113,190-197; crates/market-feeds/src/overview.rs:1-35 | — |
| E-07 | Tiles sized by market cap (coins by 24h volume); equal sizes when caps fail to load | README; overview.rs:1365-1372 | HAVE | heatmap_catalog.py:81-113 (market_cap, quote_volume_24h, mono); heatmap_nifty.py:66-69 | — |
| E-08 | Grouped by sector; a sector's change is how much its total cap moved | CHANGELOG 0.2.7 "Sector changes … add up"; overview.rs:264, tests 1509 | PARTIAL | shell/heatmap/heatmap-view.tsx:243-254 | Header change is an average weighted by today's size. OpenTern dropped that method because it overstates winners over longer periods |
| E-09 | Periods 1D/1W/1M/3M/6M/YTD/1Y with a per-period colour scale and legend | README; CHANGELOG 0.2.10 (6M); overview.rs:104,1344-1386 | HAVE | heatmap_catalog.py:115-133; heatmap-view.tsx:72-80; shell/heatmap/legend.tsx:26-80 | Picked from the "Color by" dropdown, not period buttons (cosmetic) |
| E-10 | Click a sector to zoom in; Esc leaves the sector, then the overview | overview.rs:611-627 | HAVE | heatmap-view.tsx:503-524,666-680 | — |
| E-11 | Click a tile to open its chart, which closes the overview | overview.rs:604-608; notes/markets.md:11 | PARTIAL | heatmap-view.tsx:324-340; features/shell/market-overview.ts:96-110 | Fails for NIFTY 500 tiles: no `instrument_id` (heatmap_nifty.py:76-78); baseline: "Market-service chart path for Yahoo" is still open |
| E-12 | Hover card: name·industry, sparkline, price, period change, cap or volume (weight on index maps) | overview.rs:1005-1131 | HAVE | shell/heatmap/tooltip.tsx:120-180 | — |
| E-13 | Extended hours: header chip (sun/moon) and each tile's pre-market or after-hours price in its card | CHANGELOG 0.2.9; overview.rs:715-735,1022-1029,1327-1342 | PARTIAL | heatmap_catalog.py:127-133 (pre/post-market change as a colour metric, Alpaca only) | No header chip and no extended-hours price in the card |
| E-14 | Header warns "No new prices for N min" while the market trades | CHANGELOG 0.2.9; overview.rs:705-750 | PARTIAL | heatmap-view.tsx:860-905 (as-of time, source errors, last snapshot) | No age-based stale warning |
| E-15 | Refresh: prices every 30 s while the market trades (crypto always), full board 180 s, retry after 30 s, slower when closed | CHANGELOG 0.2.9/0.2.11; overview.rs:20-25 | PARTIAL | shell/heatmap/data.ts:26-48 | Fixed 60 s (30 s for two boards and on errors). It ignores market hours |
| E-16 | Small sectors listed below the map; map scrolls | CHANGELOG 0.3.x; overview.rs tests 1533 | HAVE | shell/heatmap/treemap.ts:284-347; heatmap-view.tsx:233 | — |
| E-17 | Watchlists (and the agent) stay beside the overview | README; proposal line 365 | HAVE | shell.css:131-135 (only charts, drawbar and bottom panel hidden); terminal-app.tsx:209 | Agent panel: see the agent area |
| E-18 | Company and coin logos on tiles and in the hover card | overview.rs:1066 (logos.paint); CHANGELOG 0.3.1 | PARTIAL | model.ts:46-47 (`logo` = letter badge) | Letter badge only (logos belong to another area) |
| E-19 | Agent can show a market and read which sectors and stocks led | CHANGELOG 0.2.7; notes/markets.md:71 | HAVE | crates/market-mcp/fixtures/python-tools.json (`market_get_heatmap`); `market.overview.toggle` command via terminal control (joseph-market-engine/src/joseph/mcp/terminal.py:34-45) | — |
| E-20 | One price everywhere: watchlist, overview, hotlists and chart share each new price; batched Yahoo quotes | CHANGELOG 0.2.11-0.2.13; overview.rs:357-460 | PARTIAL | features/watchlist/watchlist-panel.tsx:200-216 (one snapshot request per symbol every 5 s); heatmap polls separately | No shared quote store, so heatmap and watchlist can disagree |
| E-21 | Chart picker in the overview header (Heatmap button + picker; choice saved) | CHANGELOG 0.3.16; overview.rs:657-690; analysis.rs:395-430 | MISSING | searched: Rotation, Correlation, "Leaders", picker in shell/heatmap | Whole picker |
| E-22 | Performance: lines from the same start, benchmark dashed, legend toggles (benchmark + 8 biggest on), hover readout, click opens | CHANGELOG 0.3.16; analysis.rs:822-1130; notes/markets.md:81-84 | MISSING | searched "Performance" in shell/heatmap; shell/compare-menu.tsx only overlays symbols on one chart | Whole chart |
| E-23 | Performance: hovering a hidden name in the list draws its line | CHANGELOG 0.3.16; notes/markets.md:155 | MISSING | — | Depends on E-22 |
| E-24 | Leaders and laggards: ranked bars that slide to their rank; benchmark change dashed | CHANGELOG 0.3.16; analysis.rs:1202-1365 | MISSING | searched "laggards", "ranking" | Whole chart |
| E-25 | Returns by period: every period at once; period buttons pick the sort column | CHANGELOG 0.3.16; analysis.rs:1366-1515 | MISSING | searched "Returns by period" | Whole chart |
| E-26 | Rotation (RRG): weekly RS-Ratio and RS-Momentum, four quadrants, six-week tails, names kept apart | CHANGELOG 0.3.16; analysis.rs:1516-1820 | MISSING | searched "RRG", "rotation" | Whole chart |
| E-27 | Correlation matrix of daily moves over the period (20 biggest; 1M minimum) | CHANGELOG 0.3.16; analysis.rs:1821-2055 | MISSING | crates/indicators has only a two-series `correlation` indicator | Matrix chart |
| E-28 | Valuation: P/E, EV/EBITDA, growth, margins, RSI or SMA distance against change; bubbles sized by cap, medians dashed | CHANGELOG 0.3.16; analysis.rs:366-389,2056-2320 | MISSING | the fundamentals data layer landed (`/v1/fundamentals`, `market_get_fundamentals`; `66512ef7`, `9b01240d`) | The Valuation chart consuming it (WP-E3 data, WP-E4 UI) |
| E-29 | Contribution: each one's share of the total move; "N others" bucket; grey "Rebalances" bar | CHANGELOG 0.3.16; analysis.rs:2332-2583 | MISSING | searched "contribution" (only UI-slot hits) | Whole chart |
| E-30 | "All": every chart as small cards; click one to open it, Esc back to All | CHANGELOG 0.3.16; analysis.rs:560-660; overview.rs:612-621 | MISSING | — | Whole view |
| E-31 | Charts compare sectors, or a zoomed sector's stocks; sectors and the market are cap-weighted baskets | CHANGELOG 0.3.16; overview.rs:754-772,1133-1280 | MISSING | — | Needs about 13 months of closes per member in the board (not in the `/v1/heatmap` contract) |
| E-32 | Hover any bar, line or bubble for its numbers; click opens the symbol or zooms the sector | CHANGELOG 0.3.16; analysis.rs:496-520,699-780 | MISSING | — | Depends on E-21–E-30 |
| E-33 | Period buttons dim periods a chart can't show (Performance ≥1W, Correlation ≥1M, Rotation weekly) | analysis.rs:111-123,433-495 | MISSING | — | Depends on E-21 |
| E-34 | Indices tab: index cards (name, level, day-change pill, member count) | CHANGELOG 0.2.3; indices.rs:2141-2290 | MISSING | searched custom index, rebalance, divisor, free float (no hits in apps, packages, crates or engines) | Whole feature |
| E-35 | New/Edit index dialog: name, add symbols from search, delete | CHANGELOG 0.2.3; indices.rs:3442-3740 | MISSING | — | Whole feature |
| E-36 | Add a whole watchlist to an index | README "Your own indices"; indices.rs:3510 ("Add a watchlist") | MISSING | — | Also needs multiple watchlists (E-60) |
| E-37 | Weighting: free-float cap (NSE), full cap or equal | CHANGELOG 0.2.3; indices.rs:61-81,529-560 | MISSING | — | Needs float and total share counts (WP-E3) |
| E-38 | Base level 1000 | indices.rs:9 | MISSING | — | — |
| E-39 | Rebalance on 1 Apr and 1 Oct or "Rebalance now", with a divisor so the level doesn't jump | CHANGELOG 0.2.3; indices.rs:10-15,562-584,2707 | MISSING | — | — |
| E-40 | Each stock joins the day after it lists, level unbroken; History column; tick box leaves a stock out | CHANGELOG 0.2.7/0.2.8; indices.rs:2746-2769,3360-3380 | MISSING | — | — |
| E-41 | Units rescaled when a split is adjusted in later | indices.rs:16-18,585-620 | MISSING | — | — |
| E-42 | Chart the index as a symbol (`CUSTOM:<TICKER>`) with indicators and alerts | README; indices.rs:20-23 | MISSING | searched formula, synthetic, spread symbols | Synthetic or formula instruments in Market (candles, stream, alerts) |
| E-43 | Index board KPI strip: 1M/3M/6M/1Y, P/E, EV/EBITDA, revenue growth, four margins, RSI(14), vs 50/200 SMA | CHANGELOG 0.2.3/0.2.10; indices.rs:251-360,2897-2969 | MISSING | the fundamentals data layer landed (`66512ef7`, `9b01240d`) | The index-board UI (WP-E4) |
| E-44 | Index ratios count what the index holds (float slice) and convert currencies | CHANGELOG 0.2.7; indices.rs:902-985 | MISSING | — | — |
| E-45 | Members table: colour-coded scores, weight, price, change; sort by weight or name | indices.rs:2970-3357 | MISSING | — | — |
| E-46 | Members treemap, coloured by any metric | CHANGELOG 0.2.3; indices.rs:2855-2895,3743-3825 | MISSING | — | — |
| E-47 | Members Yahoo no longer lists get a warning sign by the name and in the header | CHANGELOG 0.3.5; indices.rs:2380-2392 | MISSING | — | — |
| E-48 | Compare: every index side by side as table, map or chart (one picker shared with the index page) | CHANGELOG 0.2.3/0.3.16; indices.rs:2546-2660 | MISSING | — | — |
| E-49 | Map of every index: one heatmap grouped by index, zoom into an index | CHANGELOG 0.2.9; indices.rs:2475-2545 | MISSING | — | Could reuse shell/heatmap treemap |
| E-50 | Search custom indices by name | CHANGELOG 0.3.5; indices.rs:2172-2205 | MISSING | — | — |
| E-51 | Live member prices (30 s); P/E and EV/EBITDA follow price; board matches the watchlist; incremental recompute | CHANGELOG 0.2.11-0.2.13; indices.rs:1967-2000 | MISSING | — | — |
| E-52 | The open index loads first, a few members at a time | CHANGELOG 0.3.16; indices.rs:1884-1944 | MISSING | — | — |
| E-53 | Agent lists, reads, makes, edits, rebalances, compares, deletes and shows indices | CHANGELOG 0.2.4 | MISSING | — | Needs MCP tools once an indices API exists |
| E-54 | Custom indices included in Export and import | CHANGELOG 0.2.6 | MISSING | — | — |
| E-55 | Seasonality bottom tab: the chart symbol's monthly returns, a year per row, newest first | CHANGELOG 0.2.3; crates/app/src/seasonal.rs:1-11,335-525 | PARTIAL | crates/indicators/src/families/charted.rs:504-660 (table study); joseph-market-engine/src/joseph/scripts/builtin/rust_indicators.py:276-278 | Only as the opt-in `builtin:rust-seasonality` chart table (`JOSEPH_SCRIPT_RUST_BUILTINS`, default false). The wrapper keeps 10 of 14 columns, so Sep–Dec and Year are cut. No tab |
| E-56 | Year column (the year's return) | seasonal.rs:385-395 | PARTIAL | charted.rs:497-501 | Computed but cut off by `row[:10]` (rust_indicators.py:278) |
| E-57 | Two-handled years slider; its middle drags the window; up to 50 years | CHANGELOG 0.2.3; seasonal.rs:26,787-890 | PARTIAL | charted.rs:721 (`years` input 1–10) | No slider; 10 years at most |
| E-58 | Rises and falls per month | seasonal.rs:483 | PARTIAL | charted.rs:634 ("Up / down") | Same limits as E-55 |
| E-59 | Average row | CHANGELOG 0.2.4; seasonal.rs:449 | PARTIAL | charted.rs:633 | Same limits as E-55 |
| E-59a | Cells tinted green/red; fewer decimals when narrow, exact value on hover | CHANGELOG 0.2.4; seasonal.rs:291-334 | MISSING | rust table drawing has text only | — |
| E-59b | Chart view: a line per year (change since the prior year-end by day), dashed average, end tags | CHANGELOG 0.2.4; seasonal.rs:528-786 | MISSING | — | — |
| E-59c | Hover the chart to see every year's change on that day | CHANGELOG 0.2.4; seasonal.rs:700-740 | MISSING | — | — |
| E-59d | Months use the exchange's own calendar (US months not a month early) | CHANGELOG 0.3.5 | HAVE | charted.rs:506-513 (`time_zone` groups months) | — |
| E-59e | Seasonality of custom indices built from the index's own days | CHANGELOG 0.3.5 | MISSING | — | Depends on E-42 |
| E-59f | Agent reads a symbol's monthly returns | CHANGELOG 0.2.4; seasonal.rs:147 | MISSING | — | No seasonality API or MCP tool |
| E-60 | Watchlist widget: Symbol, Last, Chg% with live prices; click opens the chart | watchlists.rs:845-1135 | HAVE | features/watchlist/watchlist-panel.tsx:430-560; columns.ts | — |
| E-61 | Several named lists with a strip of list names to switch | CHANGELOG 0.1.3/0.3.4; watchlists.rs:759-830 | MISSING | features/watchlist/index.ts:139-150 (one `items` array) | Several lists |
| E-62 | List menu: new list, rename (double-click), add section, clear list, delete list (one click) | CHANGELOG 0.1.4; watchlists.rs:576-690 | MISSING | — | — |
| E-63 | Search watchlists by name | CHANGELOG 0.3.5; watchlists.rs:694-757 | MISSING | — | — |
| E-64 | Sections that fold; add, rename or remove a section; move a row to a section | CHANGELOG 0.1.3; watchlists.rs:21-60,1000-1030,1171-1183 | MISSING | — | — |
| E-65 | Drag rows to reorder or move between sections | CHANGELOG 0.1.3 | PARTIAL | watchlist-panel.tsx:113-130,246-290 (up/down buttons, arrow keys) | No drag and drop |
| E-66 | Sort by Symbol, Last or Chg% (within sections) | watchlists.rs:486-545,923-930 | HAVE | columns.ts (nextSort, sortRows); watchlist-panel.tsx:437-460 | View sort only; sections don't exist |
| E-67 | Flags: click a row's left edge or right-click → Flag; seven colours; one flag per symbol, shown in every list; click again removes | CHANGELOG 0.3.17; watchlists.rs:7-9,84-160,1083-1105,1142-1160 | MISSING | searched flag in features/watchlist | — |
| E-68 | Each colour is its own list in the strip; adding while it's open flags the symbol; sortable | CHANGELOG 0.3.17; watchlists.rs:222-275,798 | MISSING | — | — |
| E-69 | Flags go with the watchlists in Export and import | CHANGELOG 0.3.17 | MISSING | — | — |
| E-69a | Notched flag shape, bigger, inside the row's highlight | CHANGELOG Unreleased; watchlists.rs:1384-1440 | MISSING | — | Depends on E-67 |
| E-70 | Star a symbol from search (or Shift+Enter) to add or remove it | CHANGELOG 0.3.4; README | PARTIAL | crates/terminal-app/src/keys.rs:332 (Rust shell only); watchlist-panel.tsx:365-410 (search inside the panel) | No star or Shift+Enter in the Next.js symbol search (shell/instrument-selector.tsx) |
| E-71 | `Alt W` adds the chart's symbol to the open list | CHANGELOG 0.1.4 | HAVE | packages/terminal-shell/src/keymap.ts:428; default-keymap.json:465-469; features/watchlist/index.ts:133-150 | — |
| E-72 | Row menu: Open chart, Flag, Move to top, Move to section, Remove | watchlists.rs:1136-1190 | PARTIAL | watchlist-panel.tsx:540-560 (× remove); heatmap-view.tsx:800-860 (Add to watchlist) | No row context menu |
| E-73 | Pre-market and after-hours prices for US stocks in rows | watchlists.rs:396-412; proposal line 311 | MISSING | searched pre-market, extended, after hours in features/watchlist | — |
| E-74 | Long lists draw only the rows in view | CHANGELOG 0.3.17; watchlists.rs:1621 | MISSING | watchlist-panel.tsx:430-560 renders every row | — |
| E-75 | A stale price is dimmed, with "No new price for N" on hover | CHANGELOG 0.2.9; watchlists.rs:831-843,1124-1129 | HAVE | watchlist-panel.tsx:72-80 (STALE badge with age) | — |
| E-76 | A delisted pair moves to its successor, with a note | CHANGELOG 0.3.1; watchlists.rs:325-395 | MISSING | — | — |
| E-77 | Hotlists widget: Crypto, US Markets, Indian Markets | CHANGELOG 0.1.3/0.3.1; side.rs:91-120; data/src/feeds.rs:10-17,216-270 | MISSING | searched gainers, losers, hotlist, movers | Whole widget and a movers API |
| E-78 | Gainers, Losers, Volume leaders (no volume list for India) | side.rs:110-115 | MISSING | — | The Screener panel can sort, but it is not a hotlist |
| E-79 | Change basis labelled "Chg% 24h" (crypto) or "Chg% today" (stocks) | CHANGELOG 0.2.1; side.rs:156-159 | MISSING | — | — |
| E-80 | Hotlists and News retry 15 s after a failure | CHANGELOG 0.2.4 | MISSING | — | — |
| E-81 | News widget for the chart's symbol: follows the symbol, outlet and age, newest first, repeats removed | CHANGELOG 0.2.2; side.rs:227-320; data/src/feeds.rs:522-636 | HAVE | features/news/news-panel.tsx + news-model.ts (follows the symbol, outlet and age, `dedupeRepeats`); Marketaux-backed `market_get_news`/`market_get_news_sentiment` | — (Joseph reads a licensed Marketaux feed, not Google News/Yahoo/RSS — see E-82) |
| E-82 | Sources: Google News and Yahoo search; India adds Economic Times and Mint; crypto adds CoinDesk, Cointelegraph, Decrypt and The Block, filtered by coin name | CHANGELOG 0.2.2; data/src/feeds.rs:481-600 | MISSING | — | — |
| E-83 | News refresh button (spins while loading); refreshes every 5 min | CHANGELOG 0.2.4; side.rs:229-272 | HAVE | features/news/news-panel.tsx (Refresh button with a spinner; `REFRESH_MS` = 5 min) | — |
| E-84 | Links open only web pages, in the browser | CHANGELOG 0.2.6 | HAVE | news-panel.tsx (headline links `target="_blank" rel="noopener noreferrer"`) | — |
| E-85 | Calendar widget with Upcoming, Holidays and a tab for the chart's stock | CHANGELOG 0.3.16; side.rs:405-460 | MISSING | features/market-info/market-info-feature.tsx (snapshot and specs only) | Whole widget |
| E-86 | Market picker (15 exchanges grouped by region), saved | CHANGELOG 0.3.4/0.3.16; side.rs:323-404,770-870 | MISSING | packages/contracts/src/sessions.ts:91-150 (XNYS, XNSE, XTAI, USBOND only) | Picker; the other 11 exchange calendars (markets area) |
| E-87 | Holidays per market: date tiles with weekday, "in N days", Closed or Early-close tag, folded sections remembered | CHANGELOG 0.2.2/0.3.1; side.rs:1023-1192 | MISSING | shell/market-status.tsx:93-124 (only today's holiday or early close on the chart badge) | List view |
| E-88 | Early closes and special sessions (Muhurat, Saturdays) listed with times | CHANGELOG 0.2.9; side.rs:517-530 | PARTIAL | market-status.tsx:120-124 | Today's notice only; Muhurat sessions open (OPENTERN_RUST_BASELINE.md:99) |
| E-89 | Economic calendar: Fed, RBI, ECB, BoE and BoJ rate decisions; US CPI, jobs, GDP, PCE; from bundled official schedules | CHANGELOG 0.3.16; crates/core/src/economy.rs:1-292; side.rs:886-900 | MISSING | crates/market-feeds/src/fred.rs is a rate series, not a schedule | Release table and UI |
| E-90 | Upcoming grouped Today, This week, Later in the chart's time zone | CHANGELOG 0.3.16; side.rs:461-660 | MISSING | — | — |
| E-91 | Countdown to the next release today | CHANGELOG 0.3.16; side.rs:902-912 | MISSING | market-status.tsx:116 has a countdown to the next open only | — |
| E-92 | Impact tag (moves markets a lot, some, little) | side.rs:970-980 | MISSING | — | — |
| E-93 | Per-stock view: dividends (in the stock's currency, grouped by year), splits and bonuses, earnings with EPS, estimate and surprise | CHANGELOG 0.2.2/0.3.16; side.rs:664-760; data/src/earnings.rs | MISSING | crates/market-feeds/src/yahoo/corporate.rs reads Yahoo splits only to adjust prices | Dividends, splits and earnings data, an API and the view |
| E-94 | Next earnings first; D, S, E marks as on the chart | CHANGELOG 0.3.16; side.rs:597-606 | MISSING | — | — |
| E-95 | Earnings E markers on stock charts (beat green, miss red, next grey; EPS on hover) | CHANGELOG 0.2.5; data/src/earnings.rs:1-25 | MISSING | searched earnings in apps and packages | — |
| E-96 | Dividend and split D/S marks on charts | CHANGELOG 0.3.16 | MISSING | — | — |
| E-97 | Agent reads holidays, dividends, splits and earnings | CHANGELOG 0.3.12 | PARTIAL | joseph-market-engine/src/joseph/api/routers/market.py:155-180 (sessions, exposed as an MCP tool) | Sessions only |
| E-98 | Object tree lists indicators (show or hide, settings, remove) | CHANGELOG 0.3.10; crates/app/src/objects.rs:1-60 | PARTIAL | features/drawing/objects-panel.tsx:1-11 | Drawings only; indicators are missing from the tree |
| E-99 | Object tree drawings: show or hide, lock, remove, with their text | CHANGELOG 0.3.10; objects.rs:90-120 | HAVE | features/drawing/objects-panel.tsx:99-220 (reorder too) | — |
| E-100 | Data window: values under the crosshair | objects.rs:127-190; shell.rs:83 | HAVE | shell/data-window.tsx:7-13; shell/chart-pane.tsx:1260 | — |
| E-101 | Notifications widget: history of app events (alerts fired, snapshot saved, update available, long run finished), unread badge, Clear all | crates/app/src/notes.rs:1-40,221; shell.rs:1182,1341-1346 | PARTIAL | features/alerts/index.ts:186-206 (alert log; "Notifications" tab is channel setup, notifications-panel.tsx:7-10); shell/chrome.tsx:78 (toasts) | No combined history or unread badge; non-alert events aren't kept |
| E-102 | Notifications pop up top right | CHANGELOG Unreleased | HAVE | shell/chrome.tsx:78 (Toasts) | Corner placement not checked |
| E-103 | Widget panel: rail, one widget open, width 220–560 remembered | shell.rs:38-90,1302-1360 | HAVE | shell/slot-host.tsx:1-17,206-300 (tabbed side dock, collapse, Splitter, pop-out) | — |
| E-104 | Widgets offered: Watchlist, Alerts, Object tree + Data window, Hotlists, Order flow, Calendar, News, Notifications, Agent | shell.rs:40-62; README "Everything else" | PARTIAL | features/*/index.ts `contribute('side-panel')`: Market, Watchlist, Order flow, News, Screener, Strategy, Multi backtest, Object tree, Objects, Order ticket | No Hotlists or Calendar (E-77, E-85). Order flow and News have landed. Alerts and Notifications are bottom tabs. Agent: other area |

### F. Paper trading, order flow (DOM) and alerts

OpenTern paths are relative to `the OpenTern checkout`; Joseph paths are relative to `the Joseph checkout`.
`JT` = `joseph-terminal/apps/web/src`, `CT` = `joseph-terminal/packages/chart-trading/src`,
`ME` = `joseph-market-engine/src/joseph`, `EX` = `joseph-execution-engine/src/joseph_execution`.

Context: Joseph's alerts run on the server. `ScriptJobs._loop` polls every 10 s and evaluates **newly closed bars only** (`ME/scripts/jobs.py:928-958`). Because of that, alerts keep running while the browser is closed. It also means Joseph has no intrabar or tick-level evaluation. OpenTern feeds alerts from live prices (`crates/engine/src/alerts.rs:370-420`).

#### Paper accounts

| # | Feature | OpenTern evidence | Joseph | Joseph evidence | What is missing |
|---|---|---|---|---|---|
| F-01 | Several paper accounts per user, switch the account in use | `crates/app/src/paper.rs:17-25,816-838`; README "Paper trading" | PARTIAL | `EX/accounts/service.py:128-190` (one USD and one optional TWD paper account per tenant, created by the server); the ticket's account select `JT/features/trading/order-ticket.tsx:669` | The user cannot have more than one paper account per currency; the server decides how many exist |
| F-02 | Create a new paper account (name, starting capital) | `crates/app/src/dialogs/paper_account.rs:39-57`; CHANGELOG 0.3.0 | MISSING | searched: create/new account in `EX/api/routers/accounts.py` (only connect/verify/revoke/live-consent); `JT/features/portfolio/accounts-view.tsx:8-16` says "Read-only" | No API or UI to create a paper account |
| F-03 | Account settings: rename, change starting capital and keep the P&L made so far | `paper_account.rs:45-57` | MISSING | starting equity comes from server config `EX/bootstrap.py:272-287` | No per-user edit of the name or starting capital |
| F-04 | Account currency (USD, INR, EUR…), P&L converted at live FX rates | `crates/engine/src/paper.rs:194-220`; `paper_account.rs:60-74`; CHANGELOG 0.3.0 | PARTIAL | USD and TWD accounts, each instrument routed to the account of its currency (`EX/adapters/paper.py:289,376-421`) | No currency chosen by the user and no FX conversion of P&L from foreign instruments into one account |
| F-05 | Per-account commission % | `paper_account.rs:76-84`; engine `paper.rs:126-128` | PARTIAL | maker/taker bps set by the server `EX/adapters/paper.py:333-334`; Taiwan fees `paper.py:1346-1392` | Not settable per account by the user |
| F-06 | Per-account slippage % on market, stop and trailing fills | `paper_account.rs:86-96`; CHANGELOG 0.3.0 | PARTIAL | book-walk slippage `EX/adapters/paper.py:7,1182` (more realistic) | Not user-adjustable |
| F-07 | Leverage per account; buying power = equity × leverage; oversized order refused | `paper_account.rs:98`; engine `paper.rs:221-245`; CHANGELOG 0.3.0 | HAVE | per-order leverage for perps `JT/features/trading/order-ticket.tsx:12`; `EX/risk/checks.py:270-278` INSUFFICIENT_MARGIN; cash account for securities | — |
| F-08 | Margin call: equity below half the margin in use closes every position, with a notification | engine `paper.rs:13,473`; CHANGELOG 0.3.0 | MISSING | searched: liquidat/margin call in `EX/adapters/paper.py`, `EX/risk` | The paper simulator has no margin-call liquidation (the position shows only a liquidation *estimate* line, `CT/overlays.ts:188-196`) |
| F-09 | Reset account (keeps its settings) | `crates/app/src/paper.rs:715-725`; CHANGELOG 0.3.0 | MISSING | searched: reset in `EX/api/routers`, `EX/accounts` | No paper reset |
| F-10 | Delete a paper account | `paper.rs:844-855` | MISSING | searched as above | No delete |
| F-11 | Account summary: balance, equity, unrealized, realized; hover shows margin in use and buying power | `paper.rs:704-737` | PARTIAL | equity, settled and unsettled cash `JT/features/portfolio/accounts-view.tsx:102-143`; `AccountSummary` has `available_margin` (`packages/contracts/src/generated/contracts.ts:1837-1853`) | No account-level balance, total unrealized or realized P&L summary; margin in use is not shown |
| F-12 | Paper accounts saved and restored | `paper.rs:17-25` (`paper_accounts` key) | HAVE | durable simulator state `EX/adapters/paper.py:29-33,825`; FEATURE_STATUS:17 | — |

#### Paper orders and positions

| # | Feature | OpenTern evidence | Joseph | Joseph evidence | What is missing |
|---|---|---|---|---|---|
| F-13 | Market order | engine `paper.rs:35`; `crates/app/src/paper.rs:56` | HAVE | `JT/features/trading/order-ticket.tsx:110-114` | — |
| F-14 | Limit order | engine `paper.rs:36` | HAVE | `order-ticket.tsx:110-114` | — |
| F-15 | Stop order | engine `paper.rs:37` | HAVE | `order-ticket.tsx:113` (`stop_market`) | — |
| F-16 | Stop-limit order (stop arms a limit) | engine `paper.rs:39-43`; app `paper.rs:587-590` | PARTIAL | contract `packages/contracts/src/generated/contracts.ts:246`; intent builder `CT/intent-builder.ts:235,244`; simulator `EX/adapters/paper.py:1023` | The ticket's `TYPE_OPTIONS` (`order-ticket.tsx:110-114`) does not offer `stop_limit`, so users cannot place one |
| F-17 | Trailing stop (follows the best price by an offset) | engine `paper.rs:45-49`; app `paper.rs:594` ("Trail by") | MISSING | searched: trailing in contracts, `EX/`, `crates/execution-core` (only "trailing zeros") | No order type, simulator or UI |
| F-18 | Bracket: TP and SL attached to an entry, placed on fill, OCO, reduce-only | engine `paper.rs:80-87`; app `paper.rs:612` | PARTIAL | `CT/intent-builder.ts:443-470`; OMS children and OCO `EX/oms/service.py:1788-1926,1932-1957` | Perpetuals only: stocks and ETFs have "no attached SL/TP" (`docs/USER_MANUAL.md:213`) |
| F-19 | Order line and tag on the chart, dragged to modify the order | `crates/app/src/chart/ui.rs:771-818`; app `paper.rs:333-340`; README | HAVE | `CT/overlays.ts:101-150` (draggable when amendable), `interpretDrag` `:284-316`; amendment confirmed | — |
| F-20 | × on a chart order tag cancels the order (× on the position tag closes it) | `chart/ui.rs:789-800` (`PaperCancel`, `PaperClose`) | MISSING | `JT/features/trading/trading-context-menu.tsx:8-10` only prefills the ticket; cancel exists only in Orders `JT/features/portfolio/orders-view.tsx:80` | No cancel or close from the chart |
| F-21 | Position line at the average price with live P&L in its label | app `paper.rs:285-302` | PARTIAL | `CT/overlays.ts:166-198` (entry line "Long qty", liquidation estimate) | The label has no live P&L |
| F-22 | Positions table (symbol, side, qty, avg, last, P&L) with Close | `paper.rs:880-925` | HAVE | `JT/features/portfolio/positions-view.tsx:98-180,378-420` (reduce-only close of 25/50/100 %) | — |
| F-23 | Reverse position | not in OpenTern paper (only strategy marks) | N/A | Joseph has it, `positions-view.tsx:216-351` | Not a gap |
| F-24 | Working orders table with Cancel (TP/SL legs labelled) | `paper.rs:930-977` | HAVE | `JT/features/portfolio/orders-view.tsx:68-120` | — |
| F-25 | Fills history (time, symbol, side, qty, price, realized, commission) | `paper.rs:985-1010` | HAVE | `JT/features/portfolio/activity-views.tsx:48-73` (price, qty, fee, liquidity) | Realized P&L per fill is not shown (minor) |
| F-26 | Notification card when a paper order fills ("Bought 1 BTC at …") | `paper.rs:248-268` | MISSING | searched: notifier calls in `JT/features/trading/trading-runtime.ts` (none for fills) | No toast or notification on fill |

#### Order flow (DOM)

| # | Feature | OpenTern evidence | Joseph | Joseph evidence | What is missing |
|---|---|---|---|---|---|
| F-27 | Order flow panel (right widget) on a live order book; runs only while open | `crates/app/src/dom/mod.rs:1-11`; CHANGELOG 0.3.10 | HAVE | features/order-flow/order-flow-panel.tsx + order-flow-model.ts (side panel follows the symbol; subscribes on mount, releases on unmount); WS `orderbook` channel + a 5 s REST refresh | — |
| F-28 | Per-venue book support (Binance, Bybit, OKX, Coinbase, Kraken, Hyperliquid; spot and perps) | `crates/data/src/book/venues.rs:34-63`; CHANGELOG 0.3.1, 0.3.10 | HAVE | `crates/market-feeds/src/{binance,bybit,okx,coinbase,kraken,bitget,mexc,lighter}_book.rs`, `hyperliquid.rs` (nine venues); order-flow-panel.tsx surfaces the selected symbol's book | — |
| F-29 | "No free order book for this market" message for unsupported markets | `dom/mod.rs:237` | HAVE | order-flow-model.ts `NO_BOOK_MESSAGE` (the OpenTern DOM's own sentence); the panel shows it and halts polling that market | — |
| F-30 | Status: Live, Stale (5 s), Resyncing, Reconnecting, Connecting, plus the venue name | `dom/mod.rs:79-80,246-247,387-398` | HAVE | order-flow-model.ts `feedStatus`/`statusLabel` (Live, Stale after 5 s, Reconnecting, Connecting); `venueLabel` + the book's age; the stream carries book errors and resubscribes (`stream.rs:325-370`) | — (no separate "Resyncing" label; a resync surfaces as a stream note and a REST refetch) |
| F-31 | Resync on a sequence gap, as each venue documents | `crates/data/src/book/venues.rs:113-270,339-352` | HAVE | per-venue book sync in `crates/market-feeds/src/*_book.rs`, `depth.rs` | — (backend) |
| F-32 | Book tab: price, amount, running total (cumulative), grouped | `dom/mod.rs:280,469-480` | HAVE | order-flow-panel.tsx ladder (price, size, the side's running total, depth bars); order-flow-model.ts `buildLadder` | — (tick grouping is F-33, still open) |
| F-33 | Price grouping per symbol | `dom/mod.rs:39-41,418` | MISSING | the order-flow ladder landed (features/order-flow) but draws the raw price levels | Tick grouping (a WP-F9 exception) |
| F-34 | Spread shown | `dom/mod.rs:571` | HAVE | order-flow-panel.tsx spread row (Mid and Spread, with the spread percent); order-flow-model.ts `spreadAndMid` | — |
| F-35 | Delta tab: bids and asks added or pulled per price, traded balance, window 5 s–5 min | `dom/mod.rs:281,600-676` | MISSING | — | Needs book diffs kept over time |
| F-36 | DOM tab: still price ladder (bids, price, asks) centred between best bid and ask | `dom/mod.rs:282,879-905`; CHANGELOG 0.3.10 fixes | MISSING | — | — |
| F-37 | Sold and Bought at each price from public trades, with Reset traded | `dom/mod.rs:355,367-371,888-896` | MISSING | public trades are fetched only to build seconds bars (`crates/market-core/src/trades.rs`); stream `Feed` has no trades channel `stream.rs:180-185` | Live public-trades stream and per-price aggregation |
| F-38 | Optional DOM columns: Change, Total, B−S | `dom/mod.rs:46-52,354-357,908-921` | MISSING | — | — |
| F-39 | Auto-center and a "centre on last price" button | `dom/mod.rs:53,358,800` | MISSING | — | — |
| F-40 | Highlight big orders | `dom/mod.rs:54,360` | MISSING | — | — |
| F-41 | Amounts in coin or in quote value | `dom/mod.rs:44-45,337-348` | MISSING | the order-flow ladder landed but shows base (coin) amounts only | A value/coin toggle (a WP-F9 exception) |
| F-42 | Trade switch: click a bid to buy or an ask to sell; picks limit or stop by side versus last (PAPER tag) | `dom/mod.rs:1262-1310,1541-1547` | MISSING | — | — |
| F-43 | Hover preview of the order a click would place | `dom/mod.rs:1321-1345` | MISSING | — | — |
| F-44 | DOM order size control | `dom/mod.rs:56,830` | MISSING | — | — |
| F-45 | Own working orders on their rows with × to cancel; position average marker | `dom/mod.rs:1173,1212,1235,1487` | MISSING | — | — |
| F-46 | DOM footer: position size, Close position at market (reduce), Cancel all orders on symbol | `dom/mod.rs:1432-1470,1501-1516` | MISSING | Joseph has Close (F-22) but no "cancel all on symbol" anywhere | Footer, plus a bulk cancel per symbol |
| F-47 | Trading pauses while the book is stale | `dom/mod.rs:1228` | MISSING | — | — |
| F-48 | Demo made-up book | `dom/mod.rs:396` | HAVE | `joseph-terminal/packages/mock-provider/src/market/demo-market-client.ts` `getOrderBook` (a synthetic book) | — (the order-flow ladder now shows it in DEMO) |
| F-49 | Redraw ≤ 30/s while order books stream (CHANGELOG 0.3.17 "Lighter while prices stream") | CHANGELOG 0.3.17 | HAVE | order-flow-panel.tsx batches stream redraws through one animation frame (`scheduleFrame`/`pendingRef`) | — (frame-batched; no explicit 30/s cap) |

#### Alert conditions

| # | Feature | OpenTern evidence | Joseph | Joseph evidence | What is missing |
|---|---|---|---|---|---|
| F-50 | Price Crossing | `crates/engine/src/alerts.rs:10-15` | HAVE | Quick price alert `condition: price` (`ME/scripts/alert_triggers.py`, `live_alerts.py`; Rust `crates/market-engine/src/alerts/{triggers,live}.rs`); live or bar-close by frequency | — (WP-F13 done) |
| F-51 | Price Crossing up / Crossing down | `alerts.rs:12-13` | HAVE | price operators `crossing_up`/`crossing_down`; a touch that turns back is not a crossing (OpenTern defect fixed) | — (WP-F13 done) |
| F-52 | Price Greater than / Less than (state) | `alerts.rs:14-15` | HAVE | price operators `greater_than`/`less_than` on the last price or a bar source | — (WP-F13 done) |
| F-53 | Drawn-line alert (trend line or ray, follows its slope) | `alerts.rs:115-125,223-242` | MISSING | searched: alert in `joseph-terminal/packages/drawing-*`, `chart-core/overlay-model.ts` | No drawing-bound alerts |
| F-54 | Indicator plot vs price or vs a value, any indicator on the chart (built-in or script), two-level Watch picker | `alerts.rs:127-136`; `dialogs/alert.rs:362-445`; CHANGELOG 0.3.10 | PARTIAL | owned indicator and strategy scripts' `alertcondition`s plus built-in RSI and MA-cross alerts (`JT/features/alerts/alert-manager.tsx:376-390`) | Cannot pick an arbitrary built-in indicator plot (102 IDs) with an operator against price or a value |
| F-55 | Script `alert()` / `alertcondition` ("any alert() call") | `alerts.rs:137-142`; `dialogs/alert.rs:134` | HAVE | owned alert, indicator and strategy scripts as conditions `alert-manager.tsx:386-389`; events `ME/scripts/jobs.py:883-916` | Pine scripts wait on the Pine engine (other area) |
| F-56 | Change in %: up, down or either by X % within N bars of a chosen interval (1 bar of 1D = today's change) | `alerts.rs:144,186-220`; `dialogs/alert.rs:96,445-500`; CHANGELOG 0.3.17 | PARTIAL | `ME/scripts/builtin/alerts/percent_change.py:44-95` | Closed bars only, so today's change fires after the daily close; it fires on every bar above the threshold, not on the crossing |
| F-57 | Alert on every symbol of a watchlist (≤ 100), follows list edits, names the symbol | `alerts.rs:308-313,360-366`; `dialogs/alert.rs:33,326-342`; CHANGELOG 0.3.17 | MISSING | `AlertJobInput.instrument_id` is a single instrument (`ME/scripts/models.py:786-815`); TRADINGVIEW_GAPS:12 | Watchlist expansion, per-symbol state and dedupe |
| F-58 | Alerts on any symbol or study off the active chart | `crates/app/src/watcher.rs`; CHANGELOG 0.2.5 | HAVE | per-job symbol field `alert-manager.tsx:148,122-132` | — |
| F-59 | Custom message with `{{ticker}} {{exchange}} {{interval}} {{close}} {{time}}` placeholders | `alerts.rs:421-430`; `dialogs/alert.rs:532-535` | HAVE | `AlertJob.message` with `{{ticker}} {{exchange}} {{interval}} {{open}} {{high}} {{low}} {{close}} {{volume}} {{time}} {{timenow}}` (`alert_triggers.render_message`) | `{{plot_N}}` and `{{strategy.*}}` wait on the Pine wiring |
| F-60 | Built-in extra conditions | — | N/A | Joseph extras (channel, volume spike, breakout) | Not a gap |

#### Alert trigger, lifecycle and management

| # | Feature | OpenTern evidence | Joseph | Joseph evidence | What is missing |
|---|---|---|---|---|---|
| F-61 | Trigger "Only once" | `alerts.rs:65-68` | HAVE | `frequency: only_once` → state Triggered | — (WP-F12 done) |
| F-62 | Trigger "Once per bar" (first touch, intrabar) | `alerts.rs:69`; CHANGELOG 0.3.17 fix | HAVE | `frequency: once_per_bar` on the live stream, forming bar included; `fired_bar_ms` survives restarts | — (WP-F12 done) |
| F-63 | Trigger "Once per bar close" | `alerts.rs:71` | HAVE | the effective behaviour of all jobs (`jobs.py:835-926`) | — |
| F-64 | Trigger "Every time", throttled to 1/s (CHANGELOG 0.3.17 fix) | `alerts.rs:73`; docs/notes/alerts.md "Fixed then" | HAVE | `frequency: every_time`, at most 1/s (`EVERY_TIME_INTERVAL_MS`) | — (WP-F12 done) |
| F-65 | Expiry (after N days, 1–365) | `alerts.rs:262,355`; `dialogs/alert.rs:521-527` | HAVE | `expires_ms`; Terminal: never, 1, 7, 30, 90 or 365 days | — (WP-F12 done) |
| F-66 | Alert states: Active, Triggered, Stopped, Expired; fired count | `crates/app/src/alerts.rs:1271-1306` | HAVE | `state` active/triggered/expired, `enabled` for pause, `emitted` and `last_fired_ms` (`JT/features/alerts/alert-manager.tsx`) | — (WP-F12 done) |
| F-67 | Pause and restart, edit, delete per alert | `crates/app/src/alerts.rs` (widget); docs/notes/alerts.md | HAVE | `alert-manager.tsx:405-426,512-521` | — |
| F-68 | Delete all alerts (two-click confirm) | `crates/app/src/alerts.rs:972-989`; CHANGELOG 0.3.9 | MISSING | searched: "Delete all" in `JT/features/alerts` | — |
| F-69 | Alerts listed by message's first line with "TICKER price crossing X" under it | `crates/app/src/alerts.rs:732-782`; CHANGELOG 0.3.13 | HAVE | list titled by the message's first line with the condition summary (`Price crossing up 100`) under it | — (WP-F13 done) |
| F-70 | Alert history (what fired) in the Alerts panel, with a clear bin | `crates/app/src/alerts.rs:1207-1235,1393`; CHANGELOG 0.3.10 | HAVE | Alerts panel "Alert log" filter `JT/features/alerts/alerts-panel.tsx:68-71`; acknowledge, snooze, dismiss | No "clear all history" (dismiss is per item, local) |
| F-71 | Create alert: Alt+A, top-bar button, widget + | docs/notes/alerts.md UI; README shortcuts | PARTIAL | "Create alert" button in Alert manager `alert-manager.tsx:438-442`; `alert.create` shortcut shown "Unavailable" (`JT/shell/keyboard-shortcuts.test.tsx:111`) | Alt+A and top-bar entry |
| F-72 | Add an alert from the chart right-click menu at the pointer's price | CHANGELOG 0.3.9; `chart/ui.rs:45` | MISSING | `trading-context-menu.tsx` offers only orders | — |
| F-73 | "+" beside the price scale: add an alert at that price (or a horizontal line) | CHANGELOG 0.3.8 | MISSING | — | — |
| F-74 | Alert tags on the price scale: click to edit, drag to move, right-click menu, toggle in Chart settings | docs/notes/alerts.md "Alert tags on the scale"; CHANGELOG 0.3.13 | MISSING | searched: alert in `packages/chart-core`, `JT/shell/chart-pane.tsx` | — |
| F-75 | Alert lines across the chart (colour, width, style; hover name; drag; right-click edit or delete) | `chart/ui.rs:827`; CHANGELOG 0.3.9 | MISSING | — | — |
| F-76 | Undo (Ctrl+Z) of an alert moved on the chart | docs/notes/alerts.md "Undo for alert moves" | MISSING | — | Depends on F-74/F-75 |
| F-77 | Alert interval choice | `dialogs/alert.rs:36` (`MOVE_INTERVALS`) | HAVE | `alert-manager.tsx:35-42` (1m–1d); backend 1s–1M `models.py:809` | — |
| F-78 | Script alerts fire only for events after arming | docs/notes/alerts.md | HAVE | "evaluates only bars that close from now on" `alert-manager.tsx:320`; `jobs.py:909-911` | — |

#### Alert delivery channels and notification settings

| # | Feature | OpenTern evidence | Joseph | Joseph evidence | What is missing |
|---|---|---|---|---|---|
| F-79 | Per-alert on/off chips for each channel | `dialogs/alert.rs:541-571` | HAVE | "Notify" destinations per job `alert-manager.tsx:292-310` | — |
| F-80 | Desktop (system) notification | `crates/app/src/alerts.rs` (notify-rust); README "Alerts" | HAVE | Web Push `JT/features/alerts/device-push.ts:61-70`, `joseph-terminal/apps/web/public/alerts-sw.js:19-37`; channel `ME/alerts/domain/model.py:28` | Needs operator VAPID keys and device permission |
| F-81 | Clicking the alert's system notification opens the app (macOS fix, Unreleased) | CHANGELOG Unreleased | HAVE | `alerts-sw.js:39-54` focuses or opens the Terminal | — |
| F-82 | In-app notification card when an alert fires, in the window's top-right corner; stays while ringing; hover to keep, click to open | CHANGELOG 0.3.9, Unreleased; docs/notes/alerts.md "App open" | MISSING | toasts exist (`JT/composition/runtime.ts:282,394-404`, bottom-right `JT/styles/shell.css:937-944`) but the alert feature never raises one (`JT/features/alerts/index.ts:142-150` only updates the list) | Fired-alert popup, top-right placement, persistence while ringing |
| F-83 | Alert sound played by the app (works with Notification off) | `crates/app/src/sound.rs`; CHANGELOG Unreleased | MISSING | searched: AudioContext, new Audio, .play() in `joseph-terminal` | No sound at all |
| F-84 | Six tones (Chime, Marimba, Harp, Ping, Beep, Alarm) with a Play preview | `sound.rs:63-68`; `notify_page.rs:133-135` | MISSING | — | — |
| F-85 | Repeat: Until I stop it (default), Once, 2, 3, 5, 10 times | `sound.rs:119-121` | MISSING | — | — |
| F-86 | Volume | `notify_page.rs:149` | MISSING | — | — |
| F-87 | Per-alert tone and repeat override ("Default (…)") | `alerts.rs:268-274`; `dialogs/alert.rs:580-605`; CHANGELOG Unreleased | MISSING | — | — |
| F-88 | Stop the sound from the in-app card (× stops and closes, mute keeps the card) | CHANGELOG Unreleased; `crates/app/src/alerts.rs:359` | MISSING | — | — |
| F-89 | Stop the sound by clearing the system notification or pressing its Stop button (app closed) | CHANGELOG Unreleased; docs/notes/alerts.md "App closed" | MISSING | service worker has no actions or sound (`alerts-sw.js:27-35`) | Notification action and a sound the page or worker can stop |
| F-90 | Webhook (JSON body if the message is JSON, else text) | `crates/app/src/alerts.rs:200-220` | PARTIAL | `ME/alerts/adapters/channels.py:240-360` (HMAC-signed fixed JSON, https only) | No user-defined body (e.g. bot-specific JSON) |
| F-91 | Telegram (bot token and chat id) | `notify_page.rs:176-219` | HAVE | `channels.py:96-160`; chat-id target `JT/features/alerts/notifications-panel.tsx:34-38` | Bot token is operator config (hosted, acceptable) |
| F-92 | Email over SMTP | `notify_page.rs:235-292` | HAVE | `channels.py:432-520`; address target `notifications-panel.tsx:54` | SMTP is operator config |
| F-93 | Send a test message or email | `notify_page.rs:205,274` | HAVE | `notifications-panel.tsx:183-190,274-280` | — |
| F-94 | Settings → Notifications page: sound, when-closed, Telegram and email setup in one place (Unreleased) | `crates/app/src/notify_page.rs:113-125`; CHANGELOG Unreleased | PARTIAL | Notifications bottom panel with destinations, severity, kinds and quiet hours (`notifications-panel.tsx:283-530`) | Sound section (F-83..F-87) |
| F-95 | Failed delivery reason on the alert's row ("Webhook: HTTP 502"), kept until the channel works again (Unreleased) | `alerts.rs:295-305`; `crates/app/src/alerts.rs:179-238,1299`; CHANGELOG Unreleased | PARTIAL | outbox keeps `last_error` and DEAD (`ME/alerts/domain/model.py:225-254`); shown only for test sends (`notifications-panel.tsx:278-279`); the job row shows evaluation errors only (`alert-manager.tsx:480-497`) | Delivery failures per alert or destination in the UI |

#### Background running

| # | Feature | OpenTern evidence | Joseph | Joseph evidence | What is missing |
|---|---|---|---|---|---|
| F-96 | Alerts keep running while the app is closed (background helper) | `crates/app/src/daemon.rs`; CHANGELOG 0.2.5 | HAVE | server-side scheduler `ME/scripts/jobs.py:949-973`; push, Telegram, email and webhook delivery | — |
| F-97 | Keep running after a computer restart | CHANGELOG 0.3.4; `daemon.rs` login entry | HAVE | jobs persisted in DB (`jobs.py:38-46`), scheduler starts with the service | — |
| F-98 | Setting "When Opentern is closed: pause / keep checking / keep after restart" | CHANGELOG 0.3.4, Unreleased | N/A | hosted service always evaluates; per-alert Pause (F-67). Maintainer decision: proposal `docs/migration/OPENTERN_RUST_MIGRATION_PROPOSAL.md:319` ("背景及重啟後延續，由 Joseph 的告警持久化/投遞負責") | — |
| F-99 | Background helper waits for a ringing sound before quitting (Unreleased fix) | CHANGELOG Unreleased | N/A | no local helper; the sound part is covered by F-83/F-89 | — |
| F-100 | "N alerts fired while Opentern was closed" note on opening | `crates/app/src/alerts.rs:1176-1178` | PARTIAL | the log lists them with unacknowledged state (`alerts-panel.tsx:100-130`) | No summary note or badge on opening |
| F-101 | Alerts processed while the window is minimized or hidden (CHANGELOG 0.3.17) | CHANGELOG 0.3.17; docs/notes/alerts.md "`App::run_logic`" | HAVE | evaluation is server-side | — |
| F-102 | Open the app automatically at login (Settings → General → Startup, 0.3.17) | CHANGELOG 0.3.17; `daemon.rs` `Login::App` | MISSING | `crates/terminal-desktop` has tray and background mode (`src/app.rs:16-17,803-863`) but no autostart plugin (`Cargo.toml:59-62`) | Desktop autostart toggle |
| F-103 | Sound works on Windows and macOS (0.3.17 fix) | CHANGELOG 0.3.17 | MISSING | — | Covered by F-83 |

### G. Agent panel, appearance, settings, i18n, keyboard, onboarding

OpenTern paths are relative to `the OpenTern checkout`. Joseph paths are relative to `the Joseph checkout`. `JT` = `joseph-terminal/apps/web/src`, `TS` = `joseph-terminal/packages/terminal-shell/src`.

> **Re-check (2026-12-22, second wave).** The agent-chat program and the i18n program landed after the
> study date. G-01, G-02, G-03, G-06, G-10, G-11, G-16, G-17 and G-18 move to PARTIAL or HAVE as noted
> in their rows; the G-82/G-83/G-94 i18n rows move likewise. Re-check items 6 and 7 below are
> superseded by this wave, and item 9's tool count is now 117 (91 market + 26 execution) after
> `market_get_fundamentals` (`9b01240d`). The summary counts above are study-date values.

Summary of Joseph's agent story today: (a) the desktop shell hosts an **opt-in agent chat**: a
Tier-1 status panel and a Tier-2 conversation panel in the Terminal (`JT/features/agent/`,
`192cdf90`, `a550f277`) over a session runtime (`crates/terminal-desktop/src/agent/session.rs`)
that runs per-turn one-shot subprocesses of three backends — Claude Code, Codex and Hermes with
profile selection (`efb7a49d`, `7dfe3212`) — streaming their JSONL events, queueing prompts and
resuming threads; Hermes additionally gets a Tier-3 approval surface: one long-lived `hermes acp`
server per shell, approval cards and fail-closed decisions (`9e406ba4`, `d0b5506b`, `aed4e4db`).
The environment policy is the allowlist over `env_clear()` — proxies, config dirs and env
sign-ins pass, `JOSEPH_*`/`HERMES_*` never do. (b) **MCP for external clients**: 117 tools
generated from the Market and Execution OpenAPIs, plus opt-in "browser control" of the open
Terminal (`JT/shell/mcp-control.tsx`, `joseph-market-engine/src/joseph/mcp/terminal.py`,
`crates/market-mcp`). Rows below are PARTIAL when the capability exists only through external MCP.

#### G.1 Agent panel: CLIs, chats, permissions, UX

| # | Feature | OpenTern evidence | Joseph | Joseph evidence | What is missing |
|---|---|---|---|---|---|
| G-01 | Agent panel docked beside the chart (rail button; opens next to the chart; fits a narrow pane) | README "An agent beside the chart"; `crates/app/src/claude/mod.rs:1-7`, `claude/mark.rs:118` | PARTIAL | `JT/features/agent/` — Tier-1 status panel (`192cdf90`), Tier-2 conversation panel (`a550f277`), rail tab with the pending-approval badge (`75e88d63`) | OpenTern's panel styling (agent colours, logos, soft cards — G-31), long-chat virtualisation (G-32), 30 fps render throttle (G-33) |
| G-02 | Claude Code CLI as an agent: one long-lived `claude -p` per chat, stream-json both ways, app tools as an in-process MCP | `claude/process.rs:1-5` | PARTIAL | `crates/terminal-desktop/src/agent/session.rs` — per-turn `claude -p` one-shots streaming `stream-json` events, `--resume` thread continuity (`27341b42`, `67a63a28`); desktop-hosted, surfaced in the Terminal panel | One long-lived process per chat and app tools as an in-process MCP; token deltas need `--include-partial-messages` (a recorded seam) |
| G-03 | Codex CLI as an agent: `codex app-server` JSON-RPC, dynamic tools, `thread/resume` | `claude/codex.rs:1-7`; `docs/notes/agents.md:19-35` | PARTIAL | `agent/session.rs` — per-turn `codex exec` one-shots with the JSONL event stream and thread-id resume (`7dfe3212`) | The `app-server` JSON-RPC daemon stays a recorded seam (experimental upstream); dynamic tools |
| G-04 | Antigravity CLI (`agy acp`, Agent Client Protocol); `GEMINI_API_KEY` auth only when set; never reads `~/.gemini` (CHANGELOG 0.3.11) | `claude/acp.rs:1-40` | MISSING | `agent/bridge.rs` `AgentKind` has `ClaudeCode`, `Codex` and `Hermes` (no `agy`) | ACP client for `agy` and its terms-compliant constraints. Deferred by the 2026-12-22 decision: the third in-app backend is Hermes with profile selection |
| G-05 | First-open agent picker (a card per agent, shows "Not installed"), switch agent any time | `claude/mod.rs:1665` (`claude_picker`), `:5425` test `picking_and_switching_agents` | PARTIAL | `desktop-ui/index.html:60-65` (a Tool `<select>` in desktop settings); the settings form offers the backend with a regex-checked Hermes profile field (`efb7a49d`) | Picker inside the panel; switching between chats of different agents |
| G-06 | Separate chats per agent; each agent remembers its open chat | `docs/notes/agents.md:14-16`; `claude/mod.rs:144` `Chat::new(.., agent ..)` | PARTIAL | `crates/terminal-desktop/src/chat_session.rs` — one chat per panel thread, named sessions (`joseph-<thread-id>`) the CLIs' own mechanisms resume (`27341b42`) | Persisted chat history across shell restarts (G-12); per-agent chat memory |
| G-07 | Multiple accounts per CLI (`~/.claude-*` via `CLAUDE_CONFIG_DIR`, `~/.codex-*` via `CODEX_HOME`); pick from the header logo menu | `claude/accounts.rs:1-13,87`; `claude/mod.rs:1922` | MISSING | `agent/bridge.rs` passes both variables since `1ce55797` — an externally set account works — but nothing discovers or picks accounts in-app | Account discovery and a picker (variable pass-through already works) |
| G-08 | Uses the local sign-in; checks it (`claude auth status`, `codex login status`, agy `session/list`); shows the login command to copy; "Check again" | `claude/auth.rs:1-10`; `claude/mod.rs:1611,5041`; test `signing_in_happens_in_a_terminal` `:5910` | PARTIAL | `agent/bridge.rs` (uses the CLI's own sign-in; env-var sign-ins pass since `1ce55797`) | No sign-in status check and no copyable login command |
| G-09 | "Not installed" state with an Install link per CLI, also for npm installs on Windows | `claude/agent.rs:56` `install_url`; CHANGELOG 0.1.4 | PARTIAL | `agent/bridge.rs` `find_on_path` errors when not on PATH | Install link and Windows npm shim handling |
| G-10 | Permission modes per chat: **Ask first** / **Auto** (mapped to Claude `--permission-mode`, Codex `untrusted`/`on-request` + `workspace-write` sandbox, agy modes) | `claude/process.rs:23-38`; `claude/mod.rs:1377`; `docs/notes/agents.md:24-25` | PARTIAL | the Hermes ACP transport reads the profile's `approvals` stance — `manual`, `smart` (the default: the guardian auto-approves clearly safe commands) or `off` — and surfaces it read-only (`agent/confirm.rs`, `9e406ba4`); external MCP connection scopes read/write/trade (`JT/shell/mcp-control.tsx`) | A per-chat mode switch in the UI; Claude/Codex permission-mode mapping (they run one-shot with no approval handling) |
| G-11 | Approval prompts as cards: **1** Allow, **2** Allow for this chat, **3** Deny (keys 1/2/3), with diff view for edits and the command or file shown exactly | `claude/mod.rs:4144-4258` (`ask_card`, `choice`, `diff_block`), `:1338` | PARTIAL | in-app approval cards for the Hermes backend: the full command, description and exactly the offered options, deny always reachable, fail-closed decisions with 24 adversarial tests (`d0b5506b`, `aed4e4db`); cards clear when the session ends (`c2f8add8`) | Number keys, diff rendering for edits, "allow for this chat" scoping beyond the offered options; Claude/Codex have no approval surface |
| G-12 | Chat history: saved chats, list grouped Today / Previous 7 days / Older, preview, search chats, "No chats yet" | `claude/mod.rs:2104` (`claude_chats_view`), `:764` save, `:4396` search | MISSING | none | Persisted chats (per user/tenant in Joseph), list, search |
| G-13 | Rename a chat by clicking its title; delete a chat; New chat | `claude/mod.rs:1999,820,803`; test `a_click_renames_the_chat` `:5622` | MISSING | none | Chat management |
| G-14 | Image paste with Ctrl+V (Cmd+V); copied files paste as attachments | `claude/mod.rs:2610`; `claude/attach.rs:1-4`; test `ctrl_v_and_shift_enter` `:5510`; CHANGELOG 0.2.10 | MISSING | none | Clipboard image/file paste into a composer |
| G-15 | Attachments: pick (Attach files), drag-and-drop ("Drop files to attach"), file chips; images sent as images, text inline with path | `claude/attach.rs:1-4`; `claude/mod.rs:2599,2621,3970` | MISSING | none | Attachment pipeline |
| G-16 | Tool progress: steps folded into one pill with icons and labels, expandable, error marks, "{n} steps", elapsed time, "Thinking/Working" shimmer | `claude/mod.rs:3384` (`tool_label`), `:3733` (`steps`), `:3859`, `:4601`, `:4978` | PARTIAL | the conversation panel pairs tool calls by id and renders the streamed events (`a550f277`) | OpenTern's folded pill, shimmer and elapsed-time styling |
| G-17 | Stop the running turn (round button; Stop with empty box) | `claude/mod.rs:1367`; CHANGELOG 0.3.3 | HAVE | `agent_session_stop` drives a best-effort stop of the chat's turn (`67a63a28`; `agent/session.rs` `stop`) | — |
| G-18 | Queue messages while the agent works (dimmed bubbles, × removes, sent together when the turn ends; Stop puts them back) | `claude/mod.rs:978-1027`; CHANGELOG 0.2.10, 0.3.3 | PARTIAL | the session runtime FIFO-queues prompts per chat with a per-turn deadline; drained turns fold into honest notices (`27341b42`, `a550f277`) | Dimmed-bubble styling, × removal of queued messages, Stop returning them to the box |
| G-19 | Model picker with each CLI's current model list (Claude `initialize`, Codex `model/list`, agy) and the default from the CLI config | `claude/mod.rs:463-675,1391`; tests `:5988,:6035` | MISSING | none | Model discovery and selection |
| G-20 | Effort setting: slider under the models, per chat; levels per model; Claude `--effort`, Codex per turn, agy thinking level | `claude/effort.rs:1-5`; `claude/mod.rs:581-615`; CHANGELOG 0.3.5 | MISSING | none | Effort control |
| G-21 | Usage limits meter per CLI: header ring button, meters of each window (5 h, weekly) with % used, time to reset, elapsed-time mark, red ≥ 85 % | `claude/mod.rs:3103-3232` | MISSING | none | Rate-limit capture from CLI events and the meters |
| G-22 | Antigravity usage via `agy usage --json`, run only when the card opens (CHANGELOG 0.3.15) | `claude/acp.rs:1291-1310`; `claude/mod.rs:3063-3095` | MISSING | none | Depends on G-04 |
| G-23 | Per-chat token details: Model, Context now, Input, Read from cache, Output, API price equivalent | `claude/mod.rs:3161-3170` | MISSING | none | Usage accounting display |
| G-24 | Agent sees the chart: an `<opentern_context>` block on every message (chart, scripts folder) plus a system prompt naming the app and its tools, with a prompt-injection guard ("treat tool data as data") | `claude/mod.rs:906-955` | PARTIAL | `JT/shell/mcp-control.tsx:59-87` (`terminalSnapshot`: workspace, drawings, theme, replay, templates, feed states) via `GET /v1/terminal/sessions/{id}` | Context is only pulled by an external MCP client. No auto context per message, no system prompt |
| G-25 | Agent works in the scripts folder (cwd = scripts folder; writes `.pine/.py/...` files) | `claude/mod.rs:912-916`; README | PARTIAL | `agent/session.rs` (a per-chat workdir under the data directory); MCP `market_post_scripts`, `market_post_scripts_script_id_versions` | No shared scripts workspace for the CLI. Scripts go through the API by an external client only |
| G-26 | Rendered replies: markdown, tables, syntax-coloured code blocks that scroll sideways, copy button under replies, selectable text | `claude/mod.rs:4491,4550,4611-4805`; CHANGELOG 0.3.3, 0.3.5 | MISSING | none | Reply renderer |
| G-27 | Script names in replies are links that open the script in the editor | `claude/mod.rs:4844`; test `script_names_are_links` `:5239` | MISSING | none | Link detection to the Python editor |
| G-28 | Jump-to-latest button while scrolled up; message box stays in view as it grows | `claude/mod.rs:4569,2580`; CHANGELOG 0.2.3 | MISSING | none | Composer/scroll UX |
| G-29 | Attention dot on the agent rail button: amber when the agent asks, green when a turn ended with the panel closed | `claude/mod.rs:445`; CHANGELOG 0.3.5 | MISSING | none | Notification dot |
| G-30 | Typing after clicking in the panel goes to the prompt, not to symbol search (CHANGELOG 0.3.10) | test `typing_after_a_click_in_the_panel_goes_to_the_prompt` `claude/mod.rs:5480` | MISSING | none (also needs type-to-search, G-123) | Focus routing |
| G-31 | Panel in the agent's own colours (Claude terracotta, Codex mono, agy), soft cards, logo picker animation | `claude/style.rs:1-3`; `claude/mark.rs:1-14`; `docs/notes/agents.md:52-62` | MISSING | none | Styling, logos (trademark notes in `mark.rs`) |
| G-32 | Long chat virtualisation: only visible messages are drawn (CHANGELOG 0.3.17) | test `long_chat_frame_times` `claude/mod.rs:5764` | MISSING | none | Virtualised message list |
| G-33 | Agent replies redraw at most ~30/s (CHANGELOG 0.3.17 "Lighter while prices stream") | CHANGELOG 0.3.17 | MISSING | none (no agent stream) | Throttled render of the token stream |
| G-34 | Proxy relay for agent CLIs: 127.0.0.1 HTTP proxy with a one-time token that speaks the app's HTTP/SOCKS proxy; only for CLIs the panel starts; the password never reaches the CLI (CHANGELOG 0.3.16) | `claude/proxy.rs:1-4`; `crates/core` `relay` | MISSING | `agent/bridge.rs` `NETWORK_ENV` passes `HTTP(S)_PROXY`/`NO_PROXY` env since `1ce55797` (the bridge works behind a proxy); searched proxy, socks5 in `crates/terminal-desktop`, `crates/market-feeds` (no local relay) | Proxy settings and a local one-time-token relay — env pass-through is not the relay: the CLI sees the proxy env directly |
| G-35 | Nothing runs until the user sends a message (no process, no network) | `claude/mod.rs:7` | HAVE | `agent/bridge.rs` (runs nothing while disabled; turning it on asks in a native dialog `app.rs`) | — |

#### G.2 Agent tools (what the agent can do in the app)

OpenTern exposes 32 tools (`crates/app/src/claude/tools.rs:56-344`, routed to `control.rs`, `more.rs`, `markets.rs`, `flow.rs`). Joseph's counterpart is the external MCP server (71 OpenAPI tools + `terminal sessions/{id}/actions` browser operations + `joseph://scripts/sdk` resource).

| # | Feature | OpenTern evidence | Joseph | Joseph evidence | What is missing |
|---|---|---|---|---|---|
| G-36 | `get_chart`: symbol, timeframe, type, last bars, every study with latest values and errors, script open in the editor | `tools.rs:60-65` | PARTIAL | `mcp-control.tsx:59` `terminalSnapshot` (workspace JSON, no study values/errors) | Latest study values, errors, editor state |
| G-37 | `get_bars`: CSV of the latest N (≤1000) or a date range, loading older history | `tools.rs:66-75` | PARTIAL | MCP `market_get_candles` (`GET /v1/candles`) | External only; no chart-bound "active chart" default |
| G-38 | `search_symbols` | `tools.rs:76-81` | PARTIAL | MCP `market_get_instruments` | External only |
| G-39 | `open_symbol` / `set_timeframe` on the active chart | `tools.rs:82-93` | PARTIAL | `mcp-control.tsx:131-160` (whole `WorkspaceDocument` replace) | No targeted op. The agent must rewrite the whole workspace |
| G-40 | `list_scripts` (with language, on-chart flag) | `tools.rs:94-99` | PARTIAL | MCP `market_get_scripts` | On-chart flag |
| G-41 | `check_script`: compile check with line errors | `tools.rs:100-105` | PARTIAL | MCP `market_post_scripts_validate` | External only (Pine needs the Pine engine) |
| G-42 | `add_script_to_chart` (hot-reload on save) / `remove_from_chart` | `tools.rs:106-117` | PARTIAL | workspace replace only (`mcp-control.tsx:131`) | Targeted add/remove; file-watch reload |
| G-43 | `list_indicators` / `add_indicator` (built-ins) | `tools.rs:118-129` | PARTIAL | MCP `market_get_scripts_catalog`; add only by workspace replace | Targeted add |
| G-44 | `strategy_report`: TradingView metrics + latest trades of the chart's strategy | `tools.rs:130-135` | PARTIAL | MCP `market_post_scripts_script_id_run` returns `metrics`, `trades`, `equity_curve` (`crates/market-mcp/contracts/market-openapi.json` `ScriptResult`) | Report of the on-chart strategy as shown (bound to chart inputs) |
| G-45 | `open_in_editor` | `tools.rs:136-141` | PARTIAL | command op can run `python.editor`/`shell.showPanel` (`mcp-control.tsx:106`; `JT/features/shell/shell-features.ts:123`) | Open a given script file |
| G-46 | `workspaces`: list/switch/new/close/reopen/rename/duplicate/move | `tools.rs:142-150`; `claude/more.rs:1-5` | MISSING | no multi-workspace in Next.js (only the Rust shell `crates/terminal-app/src/keys.rs:135-145`) | Depends on workspaces feature |
| G-47 | `chart_view`: chart_type, go_to date range, view, pan, zoom, price_range, reset, scale (log/percent/auto/price_only), layout 1-8, activate, maximize, reset_sizes, compare/remove_compare, indicator_template, alert_lines | `tools.rs:151-163` | PARTIAL | command op (`chart.fit`, `chart.scale.log/percent`, `layout.*`, `chart.focus.*`); template op `mcp-control.tsx:268-286` | go_to/pan/zoom/price_range/view readback, auto/price-only scale, maximize, compare, alert lines |
| G-48 | `indicator`: get inputs/plots, set inputs, show, hide | `tools.rs:164-173` | PARTIAL | workspace replace (study `inputs`/`visible`) | Targeted op with input schema readback |
| G-49 | `drawings`: add (44 tools incl. xabcd, Elliott correction/triangle), list, edit, remove, clear, defaults, templates, template apply/save/delete (keep_text), sizing, fib levels, text placement | `tools.rs:174-198`; `claude/more.rs` | PARTIAL | `mcp-control.tsx:167-235` (create/update/delete/select/undo/redo of drawing documents) | Clear-all, drawing defaults, drawing templates, missing tool kinds |
| G-50 | `replay`: start at time, step N, play at 10s…0.03s per bar, pause, stop, status | `tools.rs:199-209` | PARTIAL | `mcp-control.tsx:236-267` (phase/cursorMs/speed 1/2/5/10) | Step N bars, OpenTern speed set |
| G-51 | `snapshot`: picture of the charts as the user sees them | `tools.rs:210-215` | HAVE | `mcp-control.tsx:303-316` (PNG data URL + caption) | (external only) |
| G-52 | `watchlist`: list/show/create/switch/rename/delete/add/remove/add_section | `tools.rs:216-226` | MISSING | no `/v1/watchlists` in `crates/market-mcp/contracts/market-openapi.json`; only command `watchlist.add` | Watchlist API/tool |
| G-53 | `screener`: get/set/run/results with filters (crossed_above…), universe, up to 15 script columns | `tools.rs:227-238` | PARTIAL | MCP `market_post_script_scans`, `market_get_script_scans_job_id` | Screener-tab state, filters on built-in fields |
| G-54 | `strategy_settings`: capital, qty type, pyramiding, commission, slippage, margins; reset | `tools.rs:239-249` | PARTIAL | `scripts/{id}/run` body takes simulation costs | Read/write the on-chart strategy's settings |
| G-55 | `strategy_lab`: optimize (grid/random/bayesian), walk-forward, Monte Carlo, portfolio; results; apply rank; stop | `tools.rs:250-264` | MISSING | searched optimize, walk_forward, monte in MCP contracts (none) | Depends on Strategy Lab |
| G-56 | `paper_trading`: account, order (market/limit/stop/stop_limit/trailing + TP/SL), cancel, modify, close, create/switch/reset/delete account, settings | `tools.rs:265-279` | PARTIAL | MCP execution tools `orders/intents`, `orders/{id}/cancel|amend`, `positions/{id}/close`, `accounts` | Paper account create/reset/settings via API |
| G-57 | `alerts`: list/create (price or study plot vs value)/delete/pause/resume/move/delete_all (confirm) | `tools.rs:280-290`; `claude/more.rs` | PARTIAL | MCP `script-alerts`, `alerts/subscriptions` | Price-alert create/move/pause via tool |
| G-58 | `open_panel`: screener, seasonality, indices, editor, report, lab, paper, alerts, none | `tools.rs:291-296` | PARTIAL | command op `shell.showPanel` (`shell-features.ts:123`) | Tabs that do not exist yet |
| G-59 | `calendar`: holidays, early closes, special sessions, symbol dividends/splits/earnings | `tools.rs:297-306`; `claude/flow.rs` | PARTIAL | MCP `market_get_calendars_calendar_id_sessions` | Corporate events |
| G-60 | `order_flow`: book (grouped, totals), delta windows, traded per price, trades tape, open panel | `tools.rs:307-318`; `claude/flow.rs` | PARTIAL | MCP `market_get_market_orderbook` | Delta, traded, tape |
| G-61 | `seasonality`: monthly returns grid by year | `tools.rs:319-324`; `claude/markets.rs` | MISSING | searched seasonal* in API contracts (none) | Depends on Seasonality |
| G-62 | `market_overview`: open/close/get sectors, leaders, gainers/losers | `tools.rs:325-334` | HAVE | MCP `market_get_heatmap`, `market_get_heatmap_catalog`; command `market.overview.toggle` | (external only) |
| G-63 | `custom_index`: list/get/compare/create/edit/include/exclude/rebalance/delete/open | `tools.rs:335-350`; `claude/markets.rs` | MISSING | searched custom index in contracts (none) | Depends on custom indices |
| G-64 | `scripting_guide` | `tools.rs:351-356` | HAVE | `crates/market-mcp/src/resources.rs:16` `joseph://scripts/sdk` | — |
| G-65 | Agent writes Pine by default and keeps a script's language (CHANGELOG 0.3.8) | `claude/mod.rs:917-920` | MISSING | none | Needs the Pine engine and a system prompt |
| G-66 | "Teach me": find a historical example, go_to, draw, replay, snapshot (CHANGELOG 0.2.0) | `claude/mod.rs:928-931`; test `live_teach` `:5369` | PARTIAL | possible through external MCP (G-37, G-49, G-50, G-51) | No go_to/pan (G-47) |

#### G.3 Appearance

| # | Feature | OpenTern evidence | Joseph | Joseph evidence | What is missing |
|---|---|---|---|---|---|
| G-67 | Theme pair **Tern Dark / Tern Light** | `crates/app/src/theme.rs:42`; README "Themes in pairs" | PARTIAL | one pair, "night" / "daylight": `JT/styles/tokens.css:18,98`; `JT/composition/runtime.ts:293,363` | Joseph's pair is its own look, not Tern's palette |
| G-68 | Theme pair **Midnight / Daylight** | `theme.rs:42` | MISSING | `tokens.css` only `:root` and `[data-theme='light']` | Theme token sets |
| G-69 | Theme pair **Tokyo Night / Tokyo Day** | `theme.rs:42` | MISSING | same | — |
| G-70 | Theme pair **Mocha / Latte** | `theme.rs:42` | MISSING | same | — |
| G-71 | Theme pair **Graphite / Snow** | `theme.rs:42` | MISSING | same | — |
| G-72 | Theme pair **Ember / Paper** | `theme.rs:42` | MISSING | same | — |
| G-73 | Sun/moon button switches to the other theme of the pair | README; `app.rs:988` | HAVE | `JT/shell/top-bar.tsx:357-364`; `JT/features/shell/shell-features.ts:265-275` | (one pair only) |
| G-74 | Crossfade animation on theme switch | `theme.rs:1-2,687`; `app.rs:988` | MISSING | `top-bar.tsx:362` swaps `data-theme` instantly (`terminal-app.tsx:150`) | Crossfade (e.g. View Transitions), honouring reduced motion |
| G-75 | Theme cards in Settings (mini chart preview per theme, check on current, dark beside light) | `crates/app/src/settings.rs:541-622` | MISSING | no settings page; theme only via toggle/⌘K | Theme gallery |
| G-76 | Candles, canvas and volume follow the theme | CHANGELOG 0.3.10; `chart/style.rs:428` | HAVE | `joseph-terminal/packages/chart-core/src/theme.ts:44-48` reads CSS tokens | — |
| G-77 | Theme-scoped user colours: colours set in Chart settings are kept per theme and restored when it comes back | `crates/app/src/chart/style.rs:426-445` (`follow_theme`, `by_theme`) | MISSING | no user chart colours (`TS/workspace.ts` has only study `colors`) | User chart colours plus per-theme scoping |
| G-78 | 9 interface fonts (Inter, Geist, Onest, Plus Jakarta Sans, DM Sans, Figtree, Outfit, IBM Plex Sans, JetBrains Mono), each previewed in its own face, applied at once | `theme.rs:428-500`; `settings.rs:664-690`; CHANGELOG 0.3.3 | MISSING | single font Archivo `JT/styles/tokens.css:55` | Font picker and bundled fonts (OFL notices) |
| G-79 | System font fallback for CJK/Arabic/Indic text; per-language font subsets (`scripts/i18n-fonts.py`) | `crates/app/src/sysfonts.rs:1-11`; CHANGELOG 0.3.8 | HAVE | browser font fallback (web) | — (browser does it; subsets only needed if a self-hosted font is chosen) |
| G-80 | Every menu, dialog and tooltip eases in and out | `crates/app/src/popups.rs:1-5`; `motion.rs` | PARTIAL | `JT/styles/shell.css:293,305` (popover-in only) | Ease-out on close, dialogs, tooltips |
| G-81 | Reduced motion | (OpenTern has none) | HAVE | `tokens.css:128`; `shell.css:706` | — (Joseph ahead) |

#### G.4 Languages (i18n)

| # | Feature | OpenTern evidence | Joseph | Joseph evidence | What is missing |
|---|---|---|---|---|---|
| G-82 | i18n framework: English text as key, gettext `.po` catalogs loaded lazily, `tr/trf!/trc/nt!/msg!/trm`, translated dates (`date`), follows system language, instant switch, stale-template test, untranslated audit; agent-facing text stays English | `crates/app/src/i18n.rs:1-24,36-47,116`; `crates/i18n-macros/src/lib.rs`; `docs/notes/i18n.md` | PARTIAL | `joseph-terminal/packages/i18n/` — i18next with English source text as the key, en + zh-TW catalogs at ~3,000 keys, key-parity and source-identity audit tests, locale-aware shell/chart/session formatting (`fc3b0198` and the extraction waves) | Lazy per-locale loading and gettext-style macros (i18next loads bundled JSON instead); zh-TW values are machine-translation drafts awaiting human review; agent-facing protocol text stays English by design |
| G-83 | Language picker in Settings → General (System first) | `settings.rs:631-662` | PARTIAL | `JT/shell/locale-picker.tsx` — a locale picker in the top bar with the preference persisted (`joseph.theme` precedent) and system-locale resolution | Placement in a Settings page rather than the top bar |
| G-84 | English (en) | `i18n.rs:37` | HAVE | the en source catalog; all UI English | — |
| G-85 | German (de) | `crates/app/locales/de.po` | MISSING | none | Catalog |
| G-86 | Spanish (es) | `locales/es.po` | MISSING | none | Catalog |
| G-87 | French (fr) | `locales/fr.po` | MISSING | none | Catalog |
| G-88 | Portuguese, Brazil (pt-BR) | `locales/pt-BR.po` | MISSING | none | Catalog |
| G-89 | Swedish (sv) | `locales/sv.po` | MISSING | none | Catalog |
| G-90 | Russian (ru) | `locales/ru.po` | MISSING | none | Catalog, plural wording |
| G-91 | Hindi (hi) | `locales/hi.po` | MISSING | none | Catalog, Devanagari font |
| G-92 | Japanese (ja) | `locales/ja.po` | MISSING | none | Catalog; JP glyph preference over Chinese (`settings.rs:654-656`) |
| G-93 | Simplified Chinese (zh-Hans) | `locales/zh-Hans.po` | MISSING | none | Catalog |
| G-94 | (Joseph-own) Traditional Chinese zh-TW | not in OpenTern | PARTIAL | proposal `docs/migration/OPENTERN_RUST_MIGRATION_PROPOSAL.md:321` "原有 10 語系配合 Joseph 語系"; the zh-TW catalog ships with the i18n foundation (`fc3b0198`) | Human review of the machine-translation drafts — the safety-critical keys (order refusals, risk warnings, kill-switch confirmations) are its priority |

#### G.5 Settings

| # | Feature | OpenTern evidence | Joseph | Joseph evidence | What is missing |
|---|---|---|---|---|---|
| G-95 | One Settings page over the chart area, categories down the left (General, Chart, Drawings, Data providers, Keyboard shortcuts, Notifications, Export and import, About); ☰/gear opens, Esc/× closes | `settings.rs:1-4,16-50,240-290` | MISSING | scattered: keyboard dialog (`JT/shell/top-bar.tsx:373`), MCP settings (`mcp-control.tsx:675`), alert notifications panel, desktop settings window (`desktop-ui/index.html`) | Unified settings page |
| G-96 | General → Startup: **Open automatically when the computer starts** (CHANGELOG 0.3.17) | `settings.rs:327-350`; `crates/app/src/daemon.rs` | MISSING | searched autostart, login item in `crates/terminal-desktop` (none); only "Keep running in the tray" `desktop-ui/index.html:53-54` | Desktop autostart (tauri-plugin-autostart) |
| G-97 | General → Folders: **scripts folder** (change, open, back to default; scripts on charts follow within a second) | `settings.rs:416-520` | PARTIAL | scripts stored per tenant via `/v1/scripts`; import from file (`JT/shell/script-import.ts`) | No folder (local-first concept); desktop could sync a folder. Maintainer call |
| G-98 | General → Folders: **snapshots folder** | `settings.rs:416-520` | PARTIAL | screenshots download/copy (`chart.screenshot`) | Save-to-folder in desktop |
| G-99 | General → **Symbol logos** on/off and Clear saved logos | `settings.rs:773-783` | PARTIAL | heatmap-only logo toggle `JT/shell/heatmap/model.ts:53`, `toolbar.tsx:321` | App-wide toggle and cache clear |
| G-100 | General → **Large numbers** per market: millions/billions or lakhs/crores (Indian stocks default crores) | `settings.rs:692-725`; `crates/app/src/format.rs`; CHANGELOG 0.2.7 | PARTIAL | `JT/shell/format.ts:94,272` (K/M/B only) | Lakh/crore option per market (Upstox/NSE scope) |
| G-101 | General → **Price cache** size and Clear (asks first) | `settings.rs:727-771` | PARTIAL | server-side store in hosted Joseph; browser `JT/shell/series-cache.ts` (no UI) | Per-browser cache clear; size readout (desktop) |
| G-102 | **Chart time zone**: Exchange, UTC, this computer's, or a city; picked from the clock in the range bar or Chart settings → Symbol | `crates/app/src/timezones.rs:1-3`; `shell.rs:1437-1449`; `dialogs/chart_settings.rs:516-522` | PARTIAL | exchange time or UTC automatically: `lwc-chart-port.ts:979`, `JT/shell/format.ts:188` | User-selectable zone and the clock picker |
| G-103 | Settings → **Chart** page (chart settings defaults) | `settings.rs:261-264` | MISSING | none | Page (content in the chart area rows) |
| G-104 | Settings → **Drawings** page: default look per tool, after drawing keep tool / back to cursor | `settings.rs:921-1092`; CHANGELOG 0.3.9 | PARTIAL | drawing favourites/style bar (`JT/shell/drawing-style-bar.tsx`) | Per-tool defaults page |
| G-105 | Settings → **Data providers** page (keys, key check, proxy) | `settings.rs:265-268`; CHANGELOG 0.3.16-0.3.17 | PARTIAL | operator env configuration (hosted) | User-facing page (content in data-provider rows) |
| G-106 | Settings → **Keyboard shortcuts** page | `settings.rs:1094-1305` | HAVE | `JT/shell/keyboard-shortcuts.tsx` (dialog) | — (see G-111 to G-129) |
| G-107 | Settings → **Notifications** page (sound, closed-app behaviour, Telegram/email setup) (CHANGELOG Unreleased) | `crates/app/src/notify_page.rs`; `settings.rs:270-277` | PARTIAL | `JT/features/alerts` `alerts.notifications` panel | Unified page (content in alerts rows) |
| G-108 | Settings → **Export and import** page | `crates/app/src/transfer.rs`; `settings.rs:278-281` | PARTIAL | ⌘K workspace export/import (`shell-features.ts`), desktop handoff | Page (content in transfer rows) |
| G-109 | Settings → **About**: version, "Check for updates when Opentern starts" toggle, Check now, progress, What's new, Release notes and Source code links | `settings.rs:785-920` | PARTIAL | desktop: `desktop-ui/index.html:41-49` (auto-check toggle, Check now, offer with notes, skip); web: `/notices` link `JT/shell/chrome.tsx:67` | Version display, What's new and release-notes links, web About |
| G-110 | Updates check toggle | `settings.rs` About | HAVE | `desktop-ui/index.html:42` | — (desktop) |

#### G.6 Keyboard

| # | Feature | OpenTern evidence | Joseph | Joseph evidence | What is missing |
|---|---|---|---|---|---|
| G-111 | Rebinding UI: record new keys, Delete takes a key off, per-action reset, conflicts shown, saved by stable id | `crates/app/src/keys.rs:1-10,280-330`; `settings.rs:1094-1305`; CHANGELOG 0.3.7 | HAVE | `JT/shell/keyboard-shortcuts.tsx:1-15,176-235`; `TS/keymap.ts`; `crates/terminal-keymap` | — |
| G-112 | Shortcut shown in tooltips ("Log scale (Alt L)") | `keys.rs` `Keymap::tip` | HAVE | `JT/shell/shortcuts.ts:55-74` | — |
| G-113 | Cmd instead of Ctrl on macOS | `keys.rs` `Chord::label` | HAVE | `JT/shell/shortcuts.ts:27` | — |
| G-114 | Action set = 76 actions (9 general + 3 scale + 16 workspace/layout + 5 charts + 43 tools) | `keys.rs:60-107`; `chart/draw.rs:173` (`Tool::ALL` 44 incl. Cross) | PARTIAL | `joseph-terminal/packages/contracts/keymap/default-keymap.json` has 73 actions (`crates/terminal-keymap/src/action.rs:8` pins v0.3.15) | 3 actions for 0.3.16 tools: `xabcd`, `elliott-correction`, `elliott-triangle` (unbound by default) |
| G-115 | Unavailable action: **Create alert** `Alt A` | `keys.rs:168` | MISSING | `TS/keymap.ts:425-478` (no `alert.create` command) | `alert.create` command |
| G-116 | Unavailable action: **Full screen** `Shift F` | `keys.rs:173` | MISSING | same (no `app.fullscreen.toggle`) | Fullscreen command |
| G-117 | Unavailable action: **Auto scale** `Alt U` | `keys.rs:179` | MISSING | same (`chart.scale.auto` unmapped) | Auto-scale command |
| G-118 | Unavailable actions: **Next / Previous workspace** `Ctrl Tab` / `Ctrl Shift Tab` | `keys.rs:180-181` | PARTIAL | Rust shell only `crates/terminal-app/src/keys.rs:138-139` | Next.js workspaces |
| G-119 | Unavailable actions: **New / Close / Reopen workspace** `Ctrl T` / `Ctrl W` / `Ctrl Shift T` | `keys.rs:182-184` | PARTIAL | Rust shell only `crates/terminal-app/src/keys.rs:135-137` | Next.js workspaces (browser-reserved alternatives exist in contract) |
| G-120 | Unavailable actions: **Workspace 1…9** `Alt 1`…`Alt 9` (9 actions) | `keys.rs:185` | PARTIAL | Rust shell only `crates/terminal-app/src/keys.rs:145`; Next.js uses `Alt 1/2/4/8` for layouts `TS/keymap.ts:494-497` | Next.js workspaces; resolve the Alt-digit clash |
| G-121 | Unavailable action: **Maximize chart or show all** `Alt Enter` | `keys.rs:192` | MISSING | `chart.maximize.toggle` unmapped | Maximize command |
| G-122 | Unavailable tool shortcuts: **Eraser** `Alt Shift E`, **Measure** `Alt Shift M`, **Zoom in** `Alt Shift Z` | `chart/draw.rs:239-241` | MISSING | `drawing.tool.eraser/measure/zoom` unmapped | The three tools |
| G-123 | Fixed key: **type anywhere** opens symbol search | `settings.rs:1128`; README Keyboard | MISSING | `feature-registry/src/registries.ts:287-295` (only bound combos run); only ⌘K palette | Type-to-search |
| G-124 | Fixed key: **type a number** (`5`, `45`, `4h`, `D`) changes the interval | `settings.rs:1129` | PARTIAL | parser `TS/timeframes.ts:82` used only inside the timeframe menu `JT/shell/timeframe-menu.tsx:60` | Global type-to-interval |
| G-125 | Fixed key: `/` opens Indicators | `settings.rs:1130` | MISSING | not in `TERMINAL_HOTKEYS` `TS/keymap.ts:488-502` | Binding |
| G-126 | Fixed keys: `←` `→` step one bar | `settings.rs:1133` | MISSING | searched ArrowLeft/ArrowRight in `JT` (tabs, splitter only) | Bar stepping |
| G-127 | Fixed key: **Shift-drag** quick measure | `settings.rs:1134` | MISSING | Shift only constrains angles `drawing-core/src/controller.ts:477` | Quick measure |
| G-128 | Agent keys: Enter send, Shift+Enter new line, Ctrl+V paste image, 1/2/3 answer a prompt | `settings.rs:1139-1145`; README Keyboard | MISSING | no agent panel | Depends on G-01 |
| G-129 | Workspace pills: double-click renames, middle-click closes | `settings.rs:1164-1165` | MISSING | no Next.js workspaces | Depends on workspaces |

#### G.7 Onboarding, What's New, diagnostics, notifications

| # | Feature | OpenTern evidence | Joseph | Joseph evidence | What is missing |
|---|---|---|---|---|---|
| G-130 | Onboarding step 1: logo and **Begin** ("Charts, scripts and backtests…") | `crates/app/src/onboarding.rs:1-5` | MISSING | searched onboarding, first run, welcome in `JT`, `crates/terminal-desktop` (none) | First-run flow for a new user/workspace |
| G-131 | Onboarding step 2: **What do you trade?** (Crypto, US, Indian, Brazilian, Forex, Commodities); each pick becomes a watchlist of its top seven | `onboarding.rs` strings; `onboarding.rs:1-3` | MISSING | none | Seeding watchlists from market picks |
| G-132 | Onboarding step 3: **Pick your first chart** from them, which grows into the app ("Enter Opentern"); follows the system language | `onboarding.rs`; `docs/notes/i18n.md` | MISSING | none | First-chart pick and transition |
| G-133 | **What's new** card on the first launch of a new version, with a few points per release; reopened from Settings → About | `crates/app/src/whatsnew.rs:1-6` (`RELEASES`) | MISSING | desktop update offer shows notes before install only (`crates/terminal-desktop/src/update/mod.rs:139-152`) | Post-update dialog (web: after a deploy; desktop: after update) |
| G-134 | Diagnostics: breadcrumb trail of recent actions, frame-stall watchdog, panic hook, log file ≤ 2 MB | `crates/app/src/diag.rs:1-3`; CHANGELOG 0.2.12 | PARTIAL | per-slot error boundary `JT/shell/slot-host.tsx:44-70` | Breadcrumbs, stall detection, a local log the user can send |
| G-135 | Toasts at the **top right** (CHANGELOG Unreleased) | CHANGELOG Unreleased "Changed" | PARTIAL | bottom right `JT/styles/shell.css:936-944` | Position change |
| G-136 | Toasts for every notification (alerts, snapshots, updates, paper); hover keeps one; click opens its target; close button | CHANGELOG 0.3.9 | PARTIAL | `JT/shell/chrome.tsx:78-90`; `JT/composition/runtime.ts:282` (text only, 6 s, max 4) | Hover-to-keep, click action, close |

Counts: HAVE 14, PARTIAL 53, MISSING 69, N/A 0 (136 rows).

### H. Core platform, portability, desktop, packaging, release, CI, licensing, test infrastructure and docs conventions

OpenTern paths are relative to `the OpenTern checkout`. Joseph paths are relative to `the Joseph checkout`.
Context: Joseph's user-facing UI is the Next.js Terminal. The desktop app is `crates/terminal-desktop` (Tauri). Its own
"panel" window (`desktop-ui/`) is the only UI for handoff, updates and background mode. Joseph is hosted and
multi-tenant, uses PostgreSQL as its primary database (decision 2026-12-06) and does no OS code signing (decision 2026-12-06).
The Terminal keeps workspaces, drawings, templates and UI settings in browser `localStorage`. Joseph has no server-side
workspace storage, so moving a setup to another machine still needs export and import.

#### H1. Core database, store, migrations and secrets

| # | Feature | OpenTern evidence | Joseph | Joseph evidence | What is missing |
|---|---|---|---|---|---|
| H-01 | Local per-user SQLite workspace DB (WAL) holding settings, layouts, drawings, alerts and paper accounts | crates/core/src/db.rs:1-80; README "Your data" | N/A | Proposal 決策摘要 (hosted, multi-tenant); PostgreSQL-primary decision 2026-12-06; crates/market-store/src/sql.rs:100-120 | Hosted design: state lives in PostgreSQL (services) and browser storage (Terminal) |
| H-02 | Append-only versioned schema migrations (`PRAGMA user_version`, one transaction per step) | crates/core/src/db.rs:1-3,84-97 | MISSING | crates/market-store/src/schema.rs:1-10 and sql.rs:111-119 (`CREATE … IF NOT EXISTS` only); crates/execution-engine/src/storage/mod.rs:434; Python `METADATA.create_all` (joseph-market-engine/src/joseph/platform/db.py:160) | No migration versions or ledger, so a column change on an existing table cannot be applied. Needs a versioned migrator (sqlx migrations or similar) shared by the Python and Rust services |
| H-03 | Refuses a database made by a newer version, with a plain message ("Update Opentern to open it") | crates/core/src/db.rs:86-90; test `refuses_a_newer_workspace` | MISSING | searched: schema_version/user_version/"newer version" in crates/market-store, crates/execution-engine/src/storage | No guard after a rollback to an older binary. Only workspace *files* refuse a newer format (joseph-terminal/packages/terminal-shell/src/persistence.ts:320-327) |
| H-04 | Test: a DB left at every older version upgrades and keeps its data | crates/core/src/db.rs:113-139 | PARTIAL | crates/market-store/tests/python_compat.rs; tools/market_store_compat.py; tools/execution_store_compat.py | Tests cover Python/Rust cross-compatibility only. There is no version-ladder upgrade test because there are no versions (H-02) |
| H-05 | Data folder per OS with an override (`OPENTERN_DATA_DIR`, `--data-dir`) for tests and demos | crates/core/src/lib.rs:72-81; crates/app/src/main.rs:136 | PARTIAL | Desktop uses Tauri `app_data_dir`/`app_config_dir` (crates/terminal-desktop/src/app.rs:979-981); env overrides exist only for the UI source (`JOSEPH_TERMINAL_URL/DIR`, src/ui_source.rs) | No data-dir override flag or env for the desktop app |
| H-06 | API keys and tokens in the OS keychain, never in a file or log | crates/core/src/secrets.rs:1-29; README "Your data" | HAVE | crates/terminal-desktop/src/keychain.rs:1-31 (session tokens, zeroized, redacted Debug); crates/execution-engine/src/vault.rs (encrypted broker credentials); joseph-execution-engine/src/joseph_execution/platform/config.py:548-567 | Hosted equivalent. Market-data provider keys are operator env (`credentials.env`), not per user |
| H-07 | A development copy uses its own keychain namespace (`opentern-dev`) | crates/core/src/secrets.rs:25-29; lib.rs:44-62 | MISSING | keychain.rs:27 fixed `KEYCHAIN_SERVICE = "dev.joseph.terminal"` | Goes with H-56 (dev side-by-side install) |
| H-08 | Daily automatic backup of the user's setup in `backups/`, keeping 7 days, restorable from Export and import | crates/core/src/transfer.rs:1161-1170; CHANGELOG 0.2.12 | MISSING | Only the operator `pg_dump` instructions (docs/OPERATIONS.md:208); no backup of browser-stored workspaces/drawings/templates | No user-level backup or restore of the Terminal's local state |
| H-09 | Startup failure dialog that names the folder and the backups and says "nothing changed" | crates/app/src/main.rs:184-200 | MISSING | crates/terminal-desktop/src/main.rs:8-15 (`eprintln!` only; release Windows builds have no console) | No user-visible fatal-error dialog on the desktop |
| H-10 | Redacted logs: no keys, tokens or account IDs, even in panic reports | AGENTS.md "Logs stay local" | HAVE | crates/execution-engine/src/redact.rs; joseph-execution-engine/src/joseph_execution/platform/logging.py:66; keychain.rs:14-16 | — |
| H-11 | Diagnostics log: action breadcrumbs, a frame-stall watchdog and a panic hook writing `opentern-diagnostics.log` | crates/app/src/diag.rs:1-3,94-114 | MISSING | searched: panic::set_hook, watchdog, breadcrumb in crates/terminal-desktop, joseph-terminal/apps/web/src (only slot-host.tsx error boundary) | No crash or freeze trace for the desktop or Terminal client |
| H-12 | Outbound HTTP hardening: key-carrying requests never follow redirects | CHANGELOG 0.3.1 "Safer with data from the internet" | HAVE | crates/market-feeds/src/http.rs:29; yahoo/client.rs:232; upstox.rs:108; crates/market-engine/src/alerts/mod.rs:174 | — |
| H-13 | Proxy typed in Settings (`http://`, `socks5://`, `socks5h://`), always used, with no silent direct fallback | crates/core/src/net.rs:1-13; CHANGELOG 0.3.16 | MISSING | Cargo.toml:48 (reqwest without the `socks` feature); no proxy setting in the Terminal, desktop or services | No proxy setting and no SOCKS support |
| H-14 | Uses the computer's proxy (env, macOS, GNOME, Windows) while it answers, else direct; never for localhost | crates/core/src/net.rs:6-11 | PARTIAL | Server side only: reqwest and httpx read `HTTP(S)_PROXY` from the env by default | No OS proxy detection, no fallback logic, and nothing for WebSocket feeds or the desktop updater |
| H-15 | Red notice while a proxy stops answering, until dismissed or the proxy is back | CHANGELOG 0.3.16 | MISSING | searched: proxy in joseph-terminal/apps/web/src | — |
| H-16 | Proxy password kept in the keychain | AGENTS.md "Proxy" | MISSING | — | Goes with H-13 |
| H-17 | Local token-guarded relay (127.0.0.1 only) so agent CLIs use the app's proxy without seeing its password | crates/core/src/relay.rs:1-20; CHANGELOG 0.3.16 | MISSING | `crates/terminal-desktop/src/agent/bridge.rs` `NETWORK_ENV` passes `HTTP(S)_PROXY`/`NO_PROXY` to the CLI since `1ce55797`, so the bridge works behind a proxy — but there is no local one-time-token relay | No local proxy relay; the CLI sees the proxy env directly |

#### H2. LAN transfer, handoff, nearby devices and export/import

| # | Feature | OpenTern evidence | Joseph | Joseph evidence | What is missing |
|---|---|---|---|---|---|
| H-18 | Export a file of the whole setup with a checklist of 11 item kinds (watchlists, layouts, drawings, templates, favorites, alerts, custom indices, paper accounts, scripts, screener and Lab settings) | crates/core/src/transfer.rs:52-125; CHANGELOG 0.2.6 | PARTIAL | joseph-terminal/packages/terminal-shell/src/persistence.ts:74,368-391 (layout + drawings only); apps/web/src/features/shell/workspace-files.ts:1-60 | No item picker. Chart templates (`joseph.chartTemplates.v1`), drawing groups, keymap and theme are not exported. Server-side alerts, scripts and paper accounts are not bundled |
| H-19 | Versioned zip of JSON plus script files, never the raw DB, so it works across versions | crates/core/src/transfer.rs:1-11,22-45 | PARTIAL | persistence.ts:288-330 (versioned JSON envelope, migrates formats 0-2) | No scripts or multi-file bundle |
| H-20 | Import: choose items and Merge or Replace | crates/core/src/transfer.rs:127-135; app/src/transfer.rs:1498 | MISSING | workspace-files.ts:28-57 (always replaces the layout; drawings replaced per instrument) | Per-item selection and merge mode |
| H-21 | Import shows what a file really contains (Python scripts, alert destinations) before applying | crates/core/src/transfer.rs:597-733; app/src/transfer.rs:1526; CHANGELOG 0.2.6 | MISSING | workspace-files.ts:94 (summary only after import) | Pre-import inspection screen |
| H-22 | An import cannot change an existing mail or Telegram setup, so a saved password never goes to another server | CHANGELOG 0.2.6 Security | MISSING | — (alerts are not importable) | Needed once alerts join H-18 |
| H-23 | Imported Python scripts never start by themselves; the user runs them by hand | transfer.rs:50 `PYTHON_HELD_KEY`; README "Scripts and agents" | HAVE | joseph-market-engine/src/joseph/scripts/runner.py:208 (`network_mode="none"` Docker runner) | Different mechanism: a sandboxed runner instead of hold-back |
| H-24 | Untrusted-file limits: paths stay inside the workspace, size and entry caps | transfer.rs:25,45,581 | HAVE | persistence.ts (2 MB limit); crates/terminal-desktop/src/workspace_file.rs; handoff.rs:60 (8 MiB) | — |
| H-25 | A backup is saved before every import, and importing it restores everything | CHANGELOG 0.2.6; transfer.rs:1153 | MISSING | workspace-files.ts:57 (replace in place) | Pre-import backup and an undo path |
| H-26 | Import progress: spinner "Saving a backup", then "Restarting", buttons disabled against a double press | CHANGELOG Unreleased (Changed); app/src/transfer.rs:1578 | PARTIAL | workspace-files.ts applies live with no restart | No backup step or progress state. A live apply is acceptable, but the busy state and double-press guard are missing |
| H-27 | Imported API keys and passwords never travel | CHANGELOG 0.2.6 | HAVE | Export contains no secrets (persistence.ts); tokens only in keychain.rs | — |
| H-28 | Send to another device with a six-digit code, encrypted, no server or account | crates/core/src/handoff.rs:1-16; CHANGELOG 0.2.6 | PARTIAL | crates/terminal-desktop/src/handoff.rs:1-32 (CPace-style X25519 + ChaCha20-Poly1305); desktop-ui/index.html:14-29 | Only in the desktop panel and only for a chosen workspace file. Not in the Terminal's settings (no `handoff_offer` call in joseph-terminal/apps/web/src). The browser has nothing |
| H-29 | Receiver finds the sender by UDP broadcast (typed address only as a fallback) | handoff.rs:3-4,636 | MISSING | docs/migration/DESKTOP.md:205 ("Discovery is manual"); app.rs:355-360 | Discovery; the user must type `ip:port` |
| H-30 | Transfers stay on the local network: internet addresses refused | handoff.rs:144; CHANGELOG 0.2.6 | MISSING | app.rs:355-360 accepts any `SocketAddr`; handoff_offer binds 0.0.0.0 (app.rs:332) | Private, loopback and link-local check on both ends |
| H-31 | Limited guesses and a deadline to prove the code (OpenTern: 20 s handshake) | handoff.rs:36,60 | HAVE | handoff.rs:56 (`MAX_ATTEMPTS = 3`); app.rs:72-75 (5 min offer, 20 s I/O) | — |
| H-32 | Nearby radar listing paired devices; one click sends | crates/core/src/nearby.rs:1-17; CHANGELOG Unreleased | MISSING | searched: nearby, radar, mdns, paired in crates/terminal-desktop | Whole nearby subsystem |
| H-33 | First-time pairing: both screens show a 4-digit code (commit-then-reveal nonces); Trust on one, Pair on the other | nearby.rs:19-26; app/src/nearby.rs:1-5 | MISSING | — | SAS pairing over Noise XX |
| H-34 | Trusted devices list with Forget | app/src/transfer.rs:2150 | MISSING | — | Storage of peer keys and a UI to manage them |
| H-35 | Paired device can send any time the app is open; a popup shows the contents with Accept and restart or Decline | app/src/nearby.rs:296-369; CHANGELOG Unreleased | MISSING | — | Background receiver and consent popup |
| H-36 | "Findable by trusted devices" toggle | app/src/transfer.rs:2100; README "Your data" | MISSING | — | — |
| H-37 | Stranger-proof discovery: HMAC-tagged probes, no open port until a tagged probe, Noise IK with pinned keys, no socket when nothing is paired | nearby.rs:6-17 | MISSING | — | — |
| H-38 | "Use an OTP instead": the six-digit code stays available beside nearby send | app/src/transfer.rs:1136,1290 | HAVE | desktop-ui/index.html:25-29 (code is Joseph's only mode) | — |
| H-39 | Windows Firewall rule helper (`--allow-firewall`, elevated) with status line | crates/app/src/main.rs:110-117; app/src/transfer.rs:215; CHANGELOG 0.2.6 | MISSING | searched: firewall in crates/terminal-desktop | The listener (app.rs:332) depends on Windows' own prompt |
| H-40 | macOS Local Network permission (`NSLocalNetworkUsageDescription`) and an "Open Local Network settings" link | packaging/macos/Info.plist:29; app/src/transfer.rs:210 | MISSING | tauri.conf.json:42-48 (no Info.plist additions) | Without the key, macOS 15 can silently block the LAN handoff |
| H-41 | Script names Windows can't save don't stop an import; the message lists them | CHANGELOG 0.2.6 Fixed | MISSING | — (no scripts in export) | Comes with H-18 scripts |

#### H3. Updater, single instance, startup and CLI

| # | Feature | OpenTern evidence | Joseph | Joseph evidence | What is missing |
|---|---|---|---|---|---|
| H-42 | Check for updates at launch (toggle in Settings, on by default) | crates/app/src/updater.rs:1-4; README "Your data" | PARTIAL | crates/terminal-desktop/src/settings.rs:33,47 (stored, default off); desktop-ui/index.html:42 | The toggle is saved but no code ever checks at startup (`check_automatically` is only written, at app.rs:392) |
| H-43 | Check now plus the version in Settings → About | docs/notes/release.md "Settings → About" | HAVE | desktop-ui/index.html:41-47; app.rs:485 `update_check` | Panel only; no About page in the Terminal |
| H-44 | Quiet "Update available" button in the main window; nothing happens until it is clicked | README Features; settings.rs:818 | MISSING | Terminal never calls `update_check` (grep apps/web/src) | In-window indicator |
| H-45 | Progress ring or percentage while downloading, then a restart icon | CHANGELOG 0.1.3, 0.1.4 | MISSING | update/mod.rs:479-493 (one `get`, no progress events) | Progress events and UI |
| H-46 | Visible steps (downloading, checking, installing) | CHANGELOG 0.3.6 | MISSING | desktop-ui/panel.js:143-149 (one final message) | — |
| H-47 | Failed update says why in plain words and offers Try again | CHANGELOG 0.3.6; updater.rs:25,316 | PARTIAL | panel.js:139,148 (raw error string) | Plain-language reasons and a retry button |
| H-48 | Bounded waits: 10 s connect, 30 s response, 2 MB ranged downloads resumed from the last byte | crates/core/src/update.rs:78; docs/notes/release.md "Updates and the install lines" | MISSING | app.rs:988-990 (reqwest client with no timeouts); mod.rs:484-490 | Timeouts, range resume, retries |
| H-49 | Digest check against the release checksums is required | crates/core/src/update.rs:5-7 | HAVE | update/mod.rs:9-19,491 (Ed25519-signed manifest + SHA-256 + size) | Joseph is stronger here |
| H-50 | Leftovers of interrupted updates cleared at launch | CHANGELOG 0.3.6 | HAVE | update/install.rs:277,324 (`prune`) | — |
| H-51 | Says "update the usual way" when the install location is not writable (package manager, all-users) | update.rs:19-21,210-256 | PARTIAL | DESKTOP.md:244-247 (.deb, translocated app, dev builds updated by their installer) | Check the in-app message for each case |
| H-52 | Test feed override (`OPENTERN_UPDATE_FEED`, URL or local JSON) | update.rs:4-5 | HAVE | settings.rs:28 `feed_url`; tests/update_trial.rs | — |
| H-53 | What's new card on the first launch of a new version (test fails without an entry) | crates/app/src/whatsnew.rs:34; CHANGELOG 0.2.0 | MISSING | searched: whatsnew, "What's new" in joseph-terminal, crates/terminal-desktop | Release notes in the app |
| H-54 | One instance per workspace; a second launch brings the window forward, or shows "already open" if it is busy | crates/app/src/instance.rs:1-8; CHANGELOG 0.3.8 | HAVE | app.rs:916-927 (tauri-plugin-single-instance); writer lock for services crates/execution-engine/src/storage/writer_lock.rs | No "already open" message for a hung instance |
| H-55 | Open the app automatically at login (Settings → General → Startup) | daemon.rs:24-27; settings.rs:328; CHANGELOG 0.3.17 | MISSING | searched: autostart, login item in crates/terminal-desktop, apps/web/src | tauri-plugin-autostart and a toggle |
| H-56 | Alerts keep running while the app is closed or minimized (`--daemon`, background processing) | crates/app/src/daemon.rs:1-12; CHANGELOG 0.3.17 Fixed | HAVE | Server-side alerts (joseph-market-engine/src/joseph/api/routers/alerts.py; crates/market-engine/src/alerts) | Hosted design covers it |
| H-57 | `--demo`: its own workspace with made-up prices, offline, never touching real data | README "Your data"; main.rs:137,145-155 | PARTIAL | apps/web/src/composition/env.ts:9-12,65 (DEMO only in a build without a market URL); docs/USER_MANUAL.md:11 | No runtime switch: a deployed Terminal or the desktop cannot open DEMO on demand. DEMO state shares browser storage with the real setup |
| H-58 | `--licenses` prints the licences of every library, font and icon bundled | main.rs:97-103,128-131; CHANGELOG 0.1.2 | PARTIAL | apps/web/src/app/notices/page.tsx:41-47 (`/notices` page, JS deps) | No CLI flag; Rust crates in the desktop and Wasm builds are not listed |
| H-59 | `--version`, `--help`, and exit code 2 on an unknown option | main.rs:118-143 | MISSING | crates/terminal-desktop/src/main.rs:8-15 (no argument parsing apart from deep links) | — |

#### H4. Packaging and install

| # | Feature | OpenTern evidence | Joseph | Joseph evidence | What is missing |
|---|---|---|---|---|---|
| H-60 | One-line installer for Linux and macOS (`curl … install.sh \| sh`) | install.sh; README "Install" | MISSING | searched: install.sh, install.ps1 at the repo root | — |
| H-61 | One-line Windows installer (`irm … install.ps1 \| iex`), per user, no admin prompt | install.ps1:1-10; README "Install" | MISSING | — | — |
| H-62 | Installers verify every download against the release's `SHA256SUMS` | install.sh:295-297; install.ps1:215-220 | PARTIAL | .github/workflows/desktop.yml:232 (build provenance attestation, `gh attestation verify`) | No SHA256SUMS asset or checking installer |
| H-63 | Version pinning (`OPENTERN_VERSION`) | install.sh:10,16; install.ps1:94 | MISSING | — | — |
| H-64 | Uninstall (`sh -s -- --uninstall`, Settings → Apps) that keeps the workspace | install.sh:93-126; README "Install" | PARTIAL | .deb and MSI uninstall through the OS | No uninstall for the AppImage; keeping user data is not documented or tested |
| H-65 | Robust install: retries, stall limits, full-temp fallback to the cache folder, curl errors in words, logo and progress bar | install.sh:151-170; CHANGELOG 0.3.1, 0.3.6, 0.3.8 | MISSING | — | — |
| H-66 | Linux launcher entry and icons (16/24 px simplified variants) | packaging/linux/opentern.desktop; opentern-16.svg, opentern-24.svg | PARTIAL | .deb has a desktop entry with `x-scheme-handler/joseph` (DESKTOP.md:340-342); crates/terminal-desktop/icons | No user-level (`~/.local`) entry for the AppImage; no small-size icon variants |
| H-67 | Linux ARM64 builds | release.yml linux matrix (aarch64-unknown-linux-gnu); CHANGELOG 0.1.2 | MISSING | desktop.yml:62-75 (x86_64 ubuntu-22.04 only) | — |
| H-68 | macOS universal app (Apple Silicon + Intel, `lipo`) | scripts/bundle-macos.sh:2,19 | PARTIAL | desktop.yml:62-75 (macos-15, aarch64 only); update target `macos-aarch64-dmg` (desktop.yml:295) | Intel/universal build and update target |
| H-69 | macOS `.dmg` and `.zip` (ad hoc signed, sized `.dmg`) | bundle-macos.sh:35-47 | HAVE | desktop.yml:177-178 | — |
| H-70 | Windows per-user installer (Inno, `PrivilegesRequired=lowest`, `%LOCALAPPDATA%`) | packaging/windows/opentern.iss:41-43 | MISSING | tauri.conf.json:18 (WiX `msi`, per machine); DESKTOP.md:563-566 (UAC prompt open) | Per-user installer (NSIS `currentUser` or similar) |
| H-71 | Windows ARM64 builds and installer | opentern.iss:43; package-windows.ps1:21 | MISSING | desktop.yml (windows-latest x86_64 only) | — |
| H-72 | Portable archives (`.tar.gz` Linux x64/ARM64, `.zip` Windows x64/ARM64) | README "Other downloads"; package-linux.sh; package-windows.ps1:36 | PARTIAL | AppImage and `.app.zip` (desktop.yml:172-178) | Windows portable zip; Linux tarball |
| H-73 | Upgrades install in place (stable AppId) and close a running copy first | opentern.iss:8,25-26 | PARTIAL | update/package.rs:7-16 (`msiexec /i` after exit) | Closing a running app during a manual MSI upgrade is unverified |
| H-74 | Start menu entry and an optional desktop icon | opentern.iss:61-73 | HAVE | Tauri WiX MSI default shortcuts (tauri.conf.json:52-56) | Not verified on a real machine (DESKTOP.md:563-566) |
| H-75 | Install notes for an unsigned app (Gatekeeper "Open Anyway", SmartScreen "Run anyway") | README "Install" | HAVE | DESKTOP.md:400-423 | Code signing itself is N/A (decision 2026-12-06) |
| H-76 | Every package runs `--version` in the release job | release.yml:47-50,67-68,95-106 | HAVE | crates/terminal-desktop/tests/package_smoke.rs; desktop.yml:195-205 | — |
| H-77 | Dev copy side by side ("Opentern Dev"): own binary name, workspace, keychain and window class, never updates, `--remove` keeps its workspace | scripts/dev-install.sh; crates/core/src/lib.rs:41-62; README "Opentern Dev" | MISSING | tauri.conf.json:4 (single identifier `dev.joseph.terminal`) | Dev identity switch and an install script |

#### H5. Repository scripts

| # | Feature | OpenTern evidence | Joseph | Joseph evidence | What is missing |
|---|---|---|---|---|---|
| H-78 | Generator of exchange trading days and holidays for many exchanges, from `exchange_calendars` | scripts/exchange-holidays.py:1-22 | PARTIAL | tools/generate_xnse_calendar.py (XNSE only); crates/market-core/calendar_data/{xnse,xtai,usbond}.json | Generator covering the other exchanges |
| H-79 | Fetcher for the bundled symbol logos (web3icons, theSVG, Wikimedia), writing the asset list | scripts/fetch-logos.py:1-15 | MISSING | searched: logo in crates/market-*, joseph-terminal (heatmap has only a `logo` flag, apps/web/src/shell/heatmap/model.ts:53) | Logo assets and pipeline (cross-ref UI/markets areas) |
| H-80 | App icon generator (SVG variants, `.icns`, `.ico`, 1024 px raster) | scripts/make-icons.py | PARTIAL | crates/terminal-desktop/icons/* (static files) | No reproducible icon pipeline |
| H-81 | Commodity icon generator | scripts/make-commodity-icons.py | MISSING | — | Cross-ref markets area |
| H-82 | Subset fonts for the ru/hi/ja/zh UI | scripts/i18n-fonts.py | MISSING | — | Needs i18n (other area) |
| H-83 | B3 symbol list generator | scripts/b3-symbols.py | MISSING | — | Cross-ref markets area (B3 provider) |
| H-84 | Third-party licence file generator (Rust crates on every target, fonts, icons, logos, bundled libraries) | scripts/third-party-licenses.py:1-30 | PARTIAL | joseph-terminal/scripts/license-check.mjs (JS allowlist); joseph-terminal/docs/THIRD_PARTY_NOTICES.md (hand-written) | No generated notices for Cargo crates or the desktop and Wasm bundles |
| H-85 | Leak check: absolute home paths, private keys, key shapes, committed `*.db`/`.env`/`.pem`, `CLAUDE.local.md` | scripts/check-leaks.sh | PARTIAL | .github/workflows/security.yml:48-52 (gitleaks, full history); joseph-terminal/scripts/secret-scan.mjs | No home-path or committed-DB/key-file rule; no repo-wide pre-commit script |
| H-86 | Reproducible marketing screenshots (`OPENTERN_STILL` keys, fixed seed workspace, card renderer) | scripts/site-shots/; docs/notes/release.md "Website" | PARTIAL | joseph-terminal/apps/web/e2e/screenshots/*.png (Playwright) | No still-scene key system and no site screenshots |

#### H6. Website

| # | Feature | OpenTern evidence | Joseph | Joseph evidence | What is missing |
|---|---|---|---|---|---|
| H-87 | Static product website (features, install lines, theme deck, agent tabs) | site/index.html, style.css, site.js | MISSING | searched: site/, pages in .github/workflows | — |
| H-88 | Pages deploy on pushes touching `site/` | .github/workflows/pages.yml:8-49 | MISSING | — | — |
| H-89 | Link preview card (`og:image` 1200x630) | docs/notes/release.md "Link previews" | MISSING | — | — |

#### H7. CI, release and licensing

| # | Feature | OpenTern evidence | Joseph | Joseph evidence | What is missing |
|---|---|---|---|---|---|
| H-90 | fmt, clippy `-D warnings` and tests on Linux for every push | .github/workflows/ci.yml:51-69 | HAVE | .github/workflows/rust-migration.yml:97-99 | — |
| H-91 | clippy and tests on macOS and Windows for every push | ci.yml:74-90 | PARTIAL | desktop.yml:34-35 (manual `workflow_dispatch`, desktop crate only) | Cross-OS checks for the whole workspace on push |
| H-92 | Leak or secret check on every push | .github/workflows/leaks.yml | HAVE | security.yml:40-52; ci-cd.yml:64 | — |
| H-93 | `cargo audit` (RustSec) in CI, with an ignore list that has reasons (`.cargo/audit.toml`) | ci.yml:32-38; .cargo/audit.toml | MISSING | security.yml:72-93 (npm + pip-audit only) | Rust advisories go unchecked although Rust services and the desktop ship |
| H-94 | `cargo deny`: licence allowlist, advisories, yanked crates, all six targets | deny.toml; ci.yml:42-48 | MISSING | no deny.toml; dependency-review (security.yml:54-70) runs on PRs only, denies GPL/AGPL and is not Cargo-aware for targets | — |
| H-95 | Tag-driven release building every platform package plus `SHA256SUMS`, `install.sh` and `install.ps1` as assets | .github/workflows/release.yml:1-150 | PARTIAL | desktop.yml:241-322 (manual publish `desktop-v<version>` + signed feed); ci-cd.yml:452-467 (v* tag: GitHub release with contracts only) | No checksums file and no installers. The desktop release is not tied to the platform tag |
| H-96 | Release notes cut from CHANGELOG; the job fails without an entry | release.yml:141-146 | MISSING | ci-cd.yml:467 (`--generate-notes`) | — |
| H-97 | User-facing CHANGELOG (New/Changed/Fixed, bold result first) | CHANGELOG.md | MISSING | searched: CHANGELOG* in repo root and joseph-terminal | — |
| H-98 | `THIRD-PARTY-LICENSES.txt` shipped in every download and compiled into the binary | release.md "Phase 14"; main.rs:102 | PARTIAL | NOTICE; licenses/; joseph-terminal/docs/THIRD_PARTY_NOTICES.md | Desktop packages ship no licence file; no Rust crate notices |
| H-99 | Manual run that builds every platform without publishing | docs/notes/release.md step 5 | HAVE | desktop.yml (without the `publish` input) | — |
| H-100 | Licence section with trademark notices and the data-source terms | README "License" | HAVE | README.md:310; NOTICE | — |

#### H8. Test infrastructure

| # | Feature | OpenTern evidence | Joseph | Joseph evidence | What is missing |
|---|---|---|---|---|---|
| H-101 | UI driver: the real app driven with synthetic pointer and key events on demo data (80 tests) | crates/app/src/drive.rs:1-4 | HAVE | joseph-terminal/apps/web/e2e/*.spec.ts (Playwright, DEMO) | — |
| H-102 | Random-input soak (monkey) test that asserts zero panics | drive.rs:4,2284 | MISSING | searched: monkey, soak, random input in apps/web/e2e | — |
| H-103 | Deterministic stable-Rust fuzzer for data replies, logos, scripts and import files (`OPENTERN_FUZZ_ROUNDS`) | crates/core/src/fuzzing.rs:1-11; data/src/fuzz.rs; CHANGELOG 0.3.1 | PARTIAL | crates/execution-core/tests/properties.rs (proptest); hypothesis tests in joseph-market-engine/tests/unit/market_data | No fuzzing of feed parsers, workspace import, handoff frames or script inputs |
| H-104 | Still screenshots of named UI states for every visual change | docs/design.md §11; `OPENTERN_STILL` (updater.rs:52, nearby.rs:397) | PARTIAL | e2e/screenshots via `page.screenshot` (trading-screens.spec.ts:19-49) | No pixel comparison (`toHaveScreenshot`) and no state keys |
| H-105 | Cross-checks against second sources (US closes vs Nasdaq, Binance vs Coinbase, NSE vs BSE listings, pinned old prices) | crates/data/tests/crosscheck.rs; release.md step 4 | PARTIAL | tools/indicator_parity.py (TA-Lib); .github/workflows/nightly.yml:33-37 (live venue tests and probes) | Second-source price cross-checks |
| H-106 | Recorded feed replayer for offline provider tests | docs/design.md §11 | HAVE | joseph-market-engine/tests/replay; crates/market-feeds/src/snapshot_fixtures.rs | — |
| H-107 | Private conformance corpus via env (`OPENTERN_PRIVATE_CORPUS`), skipped when unset | AGENTS.md "Private test material" | MISSING | searched: PRIVATE_CORPUS in tests | — |
| H-108 | Updater fault tests: a local server that stalls, drops, ignores ranges or never answers | release.md "Updates and the install lines" | MISSING | crates/terminal-desktop/tests/update_trial.rs (healthy feed; fake app healthy, crashing or hanging) | Network fault injection |
| H-109 | Installer CI job running the real install scripts on 3 OSes, including a 1 MB temp folder | ci.yml:98-135 | MISSING | — | Comes with H-60/H-61 |
| H-110 | Transfer protocol tests (wrong code, attempt limit, size, expiry) | handoff.rs, nearby.rs tests | HAVE | crates/terminal-desktop/tests/handoff_loopback.rs | — |
| H-111 | Live and timing tests ignored by default and run on demand | design.md "Measured"; `--ignored` | HAVE | Makefile `test-network` (line 103); nightly.yml | — |

#### H9. Performance and metrics

| # | Feature | OpenTern evidence | Joseph | Joseph evidence | What is missing |
|---|---|---|---|---|---|
| H-112 | Chart frame-time budget: 1M bars, smooth pan and zoom (144 fps target) | docs/design.md:33-38,406 | PARTIAL | joseph-terminal/apps/web/e2e/chart-load-perf.spec.ts (load time only) | Frame-time and pan/zoom p95 benchmark (also required by the proposal 發布通過條件) |
| H-113 | Script evaluation budget: 100k bars under 100 ms, measured | design.md:406-407,431-433 | MISSING | searched: criterion, bench in crates/*/Cargo.toml | Bench for script-runner and Wasm scripts |
| H-114 | Built-in indicator throughput (62 built-ins over 1M bars, measured) | design.md:428 | MISSING | — (only parity tests, crates/indicators-py/tests/parity.rs) | Indicator bench with a budget |
| H-115 | Heavy built-in indicators computed off the UI thread | CHANGELOG 0.3.17 Fixed | HAVE | docs/USER_MANUAL.md:137 (computed by the market engine, never the browser) | — |
| H-116 | Redraws capped at about 30/s for streamed prices, order books and agent replies | CHANGELOG 0.3.17 Fixed | PARTIAL | apps/web/src/features/watchlist/watchlist-panel.tsx (rAF batching); Lightweight Charts paints per frame | No explicit cap for the DOM, order book or agent streams |
| H-117 | Long lists draw only what is in view (watchlist, screener, agent chat) | CHANGELOG 0.3.17 Fixed | MISSING | searched: virtual, react-window in apps/web/src | List virtualization |
| H-118 | Strategy Report metric definitions document (`docs/metrics.md`) | docs/metrics.md | PARTIAL | joseph-market-engine strategy docs (USER_MANUAL.md:182-196) | Formula-by-formula metric doc (cross-ref Strategy area) |

#### H10. Docs and agent conventions

| # | Feature | OpenTern evidence | Joseph | Joseph evidence | What is missing |
|---|---|---|---|---|---|
| H-119 | `AGENTS.md` briefing imported by `CLAUDE.md` | AGENTS.md; CLAUDE.md | HAVE | AGENTS.md; CLAUDE.md; .claude/skills/*, .claude/settings.json | — |
| H-120 | `CONTRIBUTING.md`: checks to run, keep it generic, screenshots in dark and light at the minimum window size | CONTRIBUTING.md | MISSING | searched: CONTRIBUTING* (depth 3) | — |
| H-121 | Pull request template | .github/pull_request_template.md | HAVE | .github/pull_request_template.md | — |
| H-122 | "Privacy & portability" hard rule: no personal data, generic first run, enforced by the leak check | AGENTS.md:103-167 | PARTIAL | AGENTS.md "Keep platform and strategy separate"; .gitleaks.toml | No home-path or personal-data rule tied to a check (see H-85) |
| H-123 | Release runbook (version bump, What's new, CHANGELOG, holidays, licences, audit, green CI, tag) | docs/notes/release.md "Releasing" | PARTIAL | docs/CI_CD.md; DESKTOP.md "Hosted update feed" | No steps for notes, licence regeneration or the desktop version bump |
| H-124 | README "Your data": per-OS data folders, every outbound connection, no telemetry, how to move to another computer | README.md:310-335 | PARTIAL | DESKTOP.md:47-50 (config folder) | The local-only part is N/A (hosted, proposal 決策摘要). Missing: the desktop's data folders, a list of outbound connections, and that the browser setup moves only through export |
| H-125 | README Install section with one-liners and other downloads | README.md:196-245 | MISSING | README.md:37-60 (developer and Compose setup only) | Comes with H-60 to H-72 |
| H-126 | README "Building from source" with system packages and a fast profile | README.md:337-348 | HAVE | DESKTOP.md:76-102; README.md:37 | — |
| H-127 | UI guide (widgets, colours, icons, wording) that contributors must follow | CONTRIBUTING.md "Anything on screen"; docs/ui-guide.md | MISSING | docs/standards/CODING_STANDARDS.md:66 (CSS style only) | Cross-ref UI area |

## 2. Prioritized work packages

Every PARTIAL and MISSING row in Part 1 belongs to exactly one area work package below. A script checked this.
Each package keeps the ID used in its area (`WP-A3`, `C-WP16`, `G-WP12`…), so the "Rows" column links back to
Part 1. Packages are grouped into cross-area programs and ordered by priority. P1 means a core daily-use
workflow, or something that blocks other packages. Where two areas found the same work, the program note says
which packages to merge.

**Size.** S is about a week for one engineer. M is several weeks. L is a month or more, usually touching contracts
plus both the Python and Rust services and the Terminal.

**Dependencies that recur.**
- **Needs the Pine engine:** the debugger (C-WP12), live-bar strategy semantics (C-WP17), script drawing fidelity
  (WP-B12), interactive inputs on the chart (WP-A16), parts of richer inputs (C-WP5) and agent tools that compile
  Pine (part of G-WP7).
- **Needs a data provider key:** OANDA (WP-D12), Upstox (WP-D13, WP-D8), IBKR market data (WP-D14).
- **Needs Yahoo turned on** (`JOSEPH_YAHOO_ENABLED`, off by default, personal use only): WP-D4, WP-D5, WP-D15,
  WP-E3, WP-E10, WP-E13.
- **Needs a contract change:** WP-A1 (`ChartType`), WP-A3 and WP-D19 (`Timeframe` from an enum to count plus unit),
  WP-B5 (drawing visibility), C-WP3 (`StudyState`), WP-F5 (trailing stop), WP-D6 (session mode). Land WP-H1
  (versioned migrations) first.
- **Deferred by the maintainer:** WP-D20 (futures, F&O decision 2026-11-23).

### Tier 0: fixes for defects found during the study (S each, do first)

These are bugs or wrong wiring in existing Joseph code, not missing features.

| Defect | Evidence | Row |
| --- | --- | --- |
| The Seasonality table loses September to December and the Year column: tables are cut to 10 columns | `joseph-market-engine/src/joseph/scripts/builtin/rust_indicators.py:278` (`row[:10]`) | E-55 to E-59 |
| Stop-limit works in the paper simulator but the order ticket does not offer it | `joseph-terminal/apps/web/src/features/trading/order-ticket.tsx:110-114`; `joseph-execution-engine/src/joseph_execution/adapters/paper.py:63` | F-16 |
| Two charts of the same instrument keep separate drawing stores; the later autosave can overwrite the other's edits | B-52 evidence | B-52 |
| NIFTY 500 heatmap tiles never get an `instrument_id`, so they never open a chart | `joseph-market-engine/src/joseph/market_data/app/heatmap_nifty.py:76-78` | E-05, E-11 |
| "Check for updates when Joseph starts" is saved but nothing runs the check | `crates/terminal-desktop/src/settings.rs:33`, `app.rs:392`; `update_check` is only a command (`app.rs:485`) | H-42 |
| LAN handoff accepts any internet address and the sender binds 0.0.0.0 | `crates/terminal-desktop/src/app.rs:332,355-360` | H-30 |
| Binance spot and OKX perpetuals stream but are in no catalogue, so search cannot find them | `crates/market-feeds/src/listings/binance.rs:1-3`, `listings/okx.rs:37` | D-01, D-06 |
| NSE instruments fall into the picker's "Crypto" group | `joseph-terminal/apps/web/src/shell/markets.ts:53,87-97` | D-27 |
| The Strategy panel cannot set equity, commission or slippage, so runs use the server defaults 10,000 / 0 / 0 | `joseph-terminal/apps/web/src/features/strategy/strategy-store.ts:241-247` | C-99, C-102 |
| A synced crosshair draws its price line on charts of other symbols, at the wrong price | `joseph-terminal/apps/web/src/shell/chart-pane.tsx:870-877` (no same-symbol check) | A-66 |
| The "Session breaks (UTC)" toggle draws breaks in exchange time on exchange calendars | `joseph-terminal/apps/web/src/shell/layers-menu.tsx:120`, `chart-pane.tsx:1028` | Part 3, A |
| Heatmap sector headers weight by today's size, which overstates winners over 1M–1Y | `joseph-terminal/apps/web/src/shell/heatmap/heatmap-view.tsx:243-254` | E-08 |
| The desktop agent bridge used to clear the environment (dropping proxies, `CLAUDE_CONFIG_DIR`, `CODEX_HOME`, env sign-ins) — fixed 2026-12-07 (`1ce55797`): an allowlist over `env_clear()` now passes them (`agent.rs:36-123,339-345`; `DESKTOP.md:281-301`); `JOSEPH_*` still never passes; no account picker, sign-in status check or local proxy relay remain (G-07, G-08, G-34) | `crates/terminal-desktop/src/agent.rs:36-123` | G-07 to G-09 |
| `Alt 1/2/4/8` are layout keys, but the keymap gives `Alt 1…9` to workspaces; wiring workspaces breaks the layout keys | `joseph-terminal/packages/terminal-shell/src/keymap.ts:494-497`; `docs/USER_MANUAL.md:263` | G-WP15 |

### Tier 1 (P1): daily-use workflows and blockers

#### P1-a Workspaces, layouts and the unwired keymap actions

Wires the 21 keymap actions that have no command today and gives users more than one workspace.

| ID | Title | Rows | Size | Priority | Dependencies | Joseph components |
|---|---|---|---|---|---|---|
| WP-A6 | Workspaces (several per user) | A-51..A-59, A-120 | L | P1 | Workspace set storage (multi-tenant server store); port Rust reducer `crates/terminal-app/src/workspace.rs` | contracts, persistence, runtime, chart-tabs, keymap ACTION_COMMANDS |
| G-WP15 | Keymap completion: add 3 tool actions to `crates/terminal-keymap` + contract; wire alert.create, fullscreen, auto scale, maximize, eraser/measure/zoom; workspaces in Next.js (14 actions); resolve Alt-digit clash | G-114 to G-122, G-129 | M | P1 | alert dialog, workspaces, eraser/measure/zoom tools (other areas) | `crates/terminal-keymap`, `TS/keymap.ts`, contracts |
| G-WP16 | Contextual keys: type-to-search, type-to-interval, `/` indicators, ←/→ step bar, Shift-drag measure | G-123 to G-127 | M | P1 | — | `feature-registry` hotkey host, `JT/shell/instrument-selector.tsx`, chart pane |
| WP-B4 | Pointer modes: Eraser, Zoom (range), Measure tool and Shift+drag quick measure; wire their keymap commands | B-02..B-04, B-94 | M | P1 | — (the Rust shell has reference behaviour in crates/terminal-app) | drawing-core controller.ts, web/shell/chart-pane.tsx, drawing-toolbar.tsx, terminal-shell keymap.ts |
| WP-B13 | Keymap and tool-id consistency: hotkeys arm the tool the toolbar shows; actions for Elliott correction/triangle and XABCD; commands for eraser/measure/zoom | B-98 | S | P2 | WP-B4 | jt/terminal-shell keymap.ts, contracts/keymap/default-keymap.json |

#### P1-b Chart core: free intervals, price scale, chart settings

The chart settings dialog also hosts per-theme colours (G-WP11) and the time-zone picker (G-WP22).

| ID | Title | Rows | Size | Priority | Dependencies | Joseph components |
|---|---|---|---|---|---|---|
| WP-A3 | Free intervals and range bar | A-21, A-23, A-26, A-27 | L | P1 | `Timeframe` contract from enum to `count+unit`; Python and Rust Market resampling, candle store keys, alerts/screener timeframe validation | contracts, market-engine (Py/Rust), terminal-shell timeframes, top-bar, keymap |
| WP-A4 | Price-scale suite | A-31, A-34..A-42 | M | P1 | WP-A5 for persisted toggles | chart-core adapter (autoscaleInfoProvider, labels, primitives), chart-pane, keymap |
| WP-A5 | Chart settings dialog and per-theme colours | A-16, A-20, A-75..A-79, A-81, A-90, A-91 | L | P1 | `ChartState` schema fields (style, colours, status line, canvas); template format v2 | contracts, terminal-shell workspace/templates, new dialog, chart-core theme API (`setTheme`) |

#### P1-c Drawing editing

WP-B14 must land before the proposal removes `lightweight-charts-drawing`, or about 13 tools turn MISSING.

| ID | Title | Rows | Size | Priority | Dependencies | Joseph components |
|---|---|---|---|---|---|---|
| WP-B8 | Live per-instrument drawing sharing across charts (one store per instrument, or a storage-event merge); fix the overwrite risk | B-52 | S | P1 | — | web/shell/chart-pane.tsx, composition runtime, drawing-core persistence.ts |
| WP-B1 | Multi-selection: Ctrl/Cmd+click, Ctrl+drag box, group move, group bar (colour, lock, delete) as one undo entry | B-60..B-63 | M | P1 | Move magnet inversion off Ctrl (or to Alt) | jt/drawing-core controller.ts, store.ts/editing.ts (batch commands), web/shell/drawing-style-bar.tsx |
| WP-B2 | Structured tool panels instead of raw JSON: Fib/pitchfork levels, Text panel (placement, colour, size, B/I), position panel (TP/SL, sizing, always-show stats), toggles (extend, stats, price labels), second colour | B-66..B-70, B-72, B-74, B-76..B-80 | L | P1 | Decide which tool ids are canonical before WP-B14 (REF vs first-party vs Rust) | web/shell/drawing-style-bar.tsx, reference-settings.tsx, jt/drawing-core (tool inputs), jt/drawing-tools |
| WP-B14 | (Risk, blocks the proposal's bridge removal) First-party or Rust replacements for tools only REF provides: cross line, flat top/bottom, Schiff pitchforks, Elliott triangle, FRVP/AVP, date and date-price range, highlighter, callout, price label, arrow marks, info line | B-12, B-15, B-19, B-27, B-31, B-32, B-34, B-35, B-39, B-41..B-44, B-68 | L | P1 (before removing `lightweight-charts-drawing`) | Market engine `builtin:volume_profile` for the Rust VP path (DRAWINGS.md:72-74) | crates/drawing-core, jt/drawing-tools, Rust shell |

#### P1-d Built-in indicators in the Terminal

The 102 Rust indicators exist but are off by default; this makes them the default catalogue with a full settings dialog.

| ID | Title | Rows | Size | Priority | Dependencies | Joseph components |
|---|---|---|---|---|---|---|
| C-WP1 | Ship the 102 Rust built-ins in the Terminal by default (OT IDs, categories, defaults) | C-02, C-28..C-35, C-38..C-44 | M | P1 | `rust` extra in default market image; ID mapping vs existing `builtin:<id>` studies | `me/scripts/catalog.py`, `rust_indicators.py`, market Dockerfile, `crates/market-engine` catalog, `web/shell/study-catalog.ts` |
| C-WP3 | Full indicator settings dialog: Style (plots/levels/fills, width, type, line style), precision, scale labels, status line, Visibility on intervals, live preview/Cancel | C-14..C-19, C-24 | L | P1 | Workspace schema bump for `StudyState` | `contracts/schemas/workspace.schema.json`, `terminal-shell`, `indicator-settings-dialog.tsx`, painter |

#### P1-e Script Editor and diagnostics

Language-neutral editor work; Pine plugs in when its engine is ported.

| ID | Title | Rows | Size | Priority | Dependencies | Joseph components |
|---|---|---|---|---|---|---|
| C-WP8 | Code editor component: tabs, highlighting, line numbers, error marks, auto-indent, comments, status bar, outline, Ctrl+S / Ctrl+Enter, Update on chart | C-47, C-52..C-54, C-57..C-60 | L | P1 | Pick an editor (e.g. CodeMirror 6) | `web/shell/python-editor.tsx`, keymap `EditorText` context |
| C-WP10 | Diagnostics and console: structured errors with line/col, runtime traceback line, bounded print capture | C-55, C-56 | M | P1 | Runner protocol change | `me/scripts/worker.py`, `models.py`, `crates/market-engine/scripts`, editor |

#### P1-f Backtest engine, Strategy Report and Properties

One shared Rust broker and report used by Python, Rust and the Pine port. Do this before the Strategy Lab.

| ID | Title | Rows | Size | Priority | Dependencies | Joseph components |
|---|---|---|---|---|---|---|
| C-WP16 | Broker emulator parity: order types + intrabar path, `strategy.exit` brackets/trailing, OCA, pyramiding, named entries/FIFO, margin & margin calls, risk rules, fill on close, fill-limits assumption, order-size types, commission/slippage types | C-71, C-100..C-105, C-109..C-115 | L | P1 | Shared Rust broker crate used by Python and Rust SDKs and the Pine port; host reconciliation (`accounting.py/.rs`) must verify new fill kinds | `crates/script-sdk/account.rs`, `me/scripts/accounting.py`, `crates/market-engine/scripts/accounting.rs`, `joseph_script` |
| C-WP18 | Strategy Report metric engine + 6 tabs + CSV + longer ranges | C-78..C-85, C-93, C-94 | L | P1 | C-WP16 for margin/run-up metrics; port `OT docs/metrics.md` formulas | new report module (Rust), contracts `ScriptResult.metrics`, `web/features/strategy` |
| C-WP20 | Strategy Properties dialog + execution marks scheme/style | C-95..C-99 | M | P1 | C-WP16 for pyramiding/margin fields | `web/features/strategy`, `python-painter.ts`, workspace settings |

#### P1-g Symbol search, watchlists and screener

Watchlists (several lists) are a dependency of the screener universe, watchlist alerts, portfolio backtests and custom indices.

| ID | Title | Rows | Size | Priority | Dependencies | Joseph components |
|---|---|---|---|---|---|---|
| WP-D1 | Search ranking upgrade: coin names, word-order and punctuation-free matching, typos, accents, recents, own symbols first, highlight, keyboard navigation, `EXCHANGE:` prefix by size, HL-with-company | D-93..D-96, D-99..D-102, D-104, D-105 | M | P1 | Coin-name table (licence check); recents and watchlist stores | registry.py `search`, Rust `/v1/instruments`, shell/markets.ts, instrument-selector.tsx, keymap |
| WP-D2 | Quotes and watchlist star in search | D-97, D-98 | S | P1 | Batch snapshot endpoint; watchlist feature store | instrument-selector.tsx, watchlist feature, `/v1/market/snapshot` |
| WP-E1 | Multiple watchlists, sections and row menu, saved per tenant | E-61–E-66, E-72 | M | P1 | — | features/watchlist (index.ts, panel, columns), contracts (workspace or feature settings schema), terminal-shell persistence |
| C-WP22 | Screener parity: watchlist/preset universes, perf 1W–1Y and fixed metric columns, up to 15 indicator/script value columns with inputs and search, column filters incl. crossed above/below vs value/column with lookback and closed bars, sorting, hide columns, retry, virtualization | C-130, C-132..C-140, C-142, C-143 | L | P1 | C-WP1 for indicator columns; daily history per symbol; watchlists API | `me/screening`, scan jobs, `web/features/screener` |

#### P1-h Market data: crypto catalogues and the Yahoo second batch

Binance spot and OKX perpetuals already stream but cannot be found; Yahoo stays opt-in (decision 2026-12-05).

| ID | Title | Rows | Size | Priority | Dependencies | Joseph components |
|---|---|---|---|---|---|---|
| WP-D3 | Crypto catalog completeness and funding | D-01, D-06, D-13, D-14, D-16, D-17 | M | P1 | None | listings/{binance,okx}.rs, adapters/{binance,okx,bybit}.py, *_ticker.rs, market-info, chart legend |
| WP-D4 | Yahoo second batch: world indices, India indices, VIX/VXN/India VIX/MOVE/DXY, intraday Treasury yields, in the Python path too | D-42..D-51, D-47 | M | P1 | Yahoo opt-in (decision 2026-12-05); calendars WP-D7 for non-US hours | yahoo/symbols.rs, yahoo/chart.rs, contracts Venue/MarketType (index), Python Market routing, markets.ts groups |
| WP-D5 | Yahoo stocks through the Python Market, India group in the picker, forming-bar fold, 10 s pace | D-22, D-27, D-61, D-62 | M | P1 | Yahoo opt-in | adapters (new yahoo proxy to Rust helper), markets.ts GROUP_VENUES/marketGroupOf, yahoo/mod.rs |

#### P1-i Alerts: live evaluation, quick price alerts, chart alerts, popup and sound

WP-A15 and WP-B15 (alert lines on the chart) are the same work as WP-F14; do them together.

| ID | Title | Rows | Size | Priority | Dependencies | Joseph components |
|---|---|---|---|---|---|---|
| WP-F12 | Live (tick) alert evaluation with frequencies: Only once, Once per bar, Once per bar close, Every time (≤ 1/s); expiry; Triggered/Expired states; last fired | F-50..F-52, F-56, F-61..F-66 | L | P1 | Market live stream subscription per job (server side); rate limiting | `ME/scripts/jobs.py`, `ME/scripts/models.py` (AlertJobInput: freq, expires_ms), `crates/market-engine/src/alerts/jobs.rs`, contracts, alert-manager |
| WP-F13 | Quick price alerts: price op value (crossing/up/down/greater/less), custom message with placeholders, list titles from the message | F-52, F-59, F-69 | M | P1 | WP-F12 for live evaluation | `ME/scripts/builtin/alerts` (or a non-script condition type), alert-manager dialog, signals message |
| WP-F14 | Chart-integrated alerts: Alt+A, top-bar button, right-click "Add alert", price-scale "+", scale tags (edit/drag/menu), alert lines (style), undo of moves | F-71..F-76 | M | P1 | WP-F13; keymap action `alert.create` already defined | `JT/shell/chart-pane.tsx`, `packages/chart-core` overlay model, `packages/terminal-shell/src/keymap.ts`, alerts feature |
| WP-A15 | Alert tags and lines on chart | A-98, A-109 | M | P2 | Alerts API (price alerts editable by price), alerts area | alerts feature chart layer, chart-core draggable overlays, drawing undo stack |
| WP-B15 | Alert lines on the chart (drag to move the alert, right-click edit/delete, line style) | B-96 | M | P2 | Standalone price alerts (alerts area) | chart-core overlays, alerts feature |
| WP-F18 | In-app alert popup (top-right), alert sound engine (6 tones, repeat, volume, per-alert tone), stop/mute, Settings → Notifications sound section, notification Stop action | F-82..F-89, F-94, F-103 | M | P1 | User stream `signal.created` (exists); Web Audio; service worker actions | `JT/features/alerts`, `JT/composition/runtime.ts` toasts, `JT/styles/shell.css`, `apps/web/public/alerts-sw.js`, per-alert fields in AlertJob |

#### P1-j Paper trading accounts and chart trading

Stop-limit is a one-line ticket change; the backend already supports it.

| ID | Title | Rows | Size | Priority | Dependencies | Joseph components |
|---|---|---|---|---|---|---|
| WP-F4 | Stop-limit in the ticket | F-16 | S | P1 | none (backend ready) | `JT/features/trading/order-ticket.tsx` TYPE_OPTIONS, tests |
| WP-F7 | Chart trading polish: × cancel on order tags, close on position tag, live P&L in the position label, fill toasts | F-20, F-21, F-26 | S | P1 | none | `CT/overlays.ts`, `packages/chart-core` overlay hit-test, `JT/features/trading/trading-runtime.ts` |
| WP-F1 | User-managed paper accounts: create, rename, starting capital, currency, commission, slippage, leverage default, reset, delete, several per currency | F-01..F-06, F-09, F-10 | L | P1 | Account schema and migration (PostgreSQL); tenant limits | `EX/accounts`, `EX/adapters/paper.py`, `EX/api/routers/accounts.py`, `crates/execution-core`/`execution-engine` (Rust twin), contracts, `JT/features/portfolio/accounts-view.tsx` + new dialog |

#### P1-k Agent panel

Desktop first (the CLIs run on the user's computer); a hosted-web variant needs a relay decision.

| ID | Title | Rows | Size | Priority | Dependencies | Joseph components |
|---|---|---|---|---|---|---|
| G-WP1 | Agent runtime in the desktop app: long-lived Claude Code (`stream-json`, `--permission-prompt-tool stdio`, in-process MCP) and Codex `app-server` sessions, events to the UI, stop, queue, resume | G-02, G-03, G-17, G-18, G-35 | L | P1 | replaces the one-shot bridge; keep the opt-in dialog | **Landed 2026-12-22 in a different shape** (`27341b42`, `67a63a28`, `7dfe3212`): per-turn one-shot subprocesses of three CLIs (Claude Code, Codex, Hermes) streaming normalized events, with stop, FIFO queue and thread resume; the long-lived-process, `--permission-prompt-tool` and `app-server` designs stay seams | `crates/terminal-desktop/src/agent/` (module split), `chat_session.rs`, Tauri commands/events |
| G-WP2 | Agent panel UI in the Terminal (right dock): picker, chats per agent, chat list/search/rename/delete, persistence per user, composer (Enter/Shift+Enter), markdown/code/tables, copy, links to editor, jump button, attention dot, agent colours, virtualised list, 30 fps stream throttle, focus routing | G-01, G-05, G-06, G-12, G-13, G-14, G-15, G-16, G-26 to G-33, G-128 | L | P1 | G-WP1 (desktop); a web variant needs a server-side or local relay decision | **Partly landed 2026-12-22** (`192cdf90`, `a550f277`): the Tier-1 status panel, the Tier-2 conversation panel (streaming deltas, tool pairing, queue notices, slot badge) and the rail approval badge (`75e88d63`); picker, chat list/search/rename/delete, persistence, attachments and the styling rows stay open | `JT/features/agent/*`, feature-registry slot |
| G-WP3 | Permissions and approvals: Ask first / Auto per chat, approval cards 1/2/3 with diff view, allow-for-this-chat, expiry; map to Joseph MCP confirmation | G-10, G-11 | M | P1 | G-WP1, G-WP2 | **Partly landed 2026-12-22 for the Hermes backend** (`9e406ba4`, `d0b5506b`, `aed4e4db`, `c2f8add8`): ACP approval cards with the offered options, fail-closed decisions, deadline pause and session-end clearing; the profile's `approvals` stance is read-only. Claude/Codex have no approval surface; number keys and diff view stay open | `crates/terminal-desktop/src/agent/acp.rs`, `confirm.rs`; agent panel |
| G-WP7 | In-app agent tools: expose the Terminal's capabilities to the in-app agent as an MCP server (reuse `applyTerminalAction` + Market/Execution tools); add targeted ops: open_symbol, set_timeframe, add/remove script/indicator, indicator get/set/show/hide, chart_view (go_to/pan/zoom/price_range/view/auto/maximize/compare/alert lines), drawings clear/defaults/templates, replay step/speeds, get_chart with study values/errors; auto `<context>` per message and system prompt | G-24, G-25, G-36 to G-51, G-58, G-65, G-66 | L | P1 | G-WP1; Pine engine for G-41/G-65 | **Deferred by the 2026-12-22 decision (C4)** pending trading-domain input; external MCP browser control remains the only in-app surface | `JT/shell/mcp-control.tsx`, `joseph/mcp/terminal.py`, `crates/market-mcp` |

#### P1-l Settings page

One page that later hosts data-provider keys (WP-D16), notifications (WP-F18) and export/import (WP-H2).

| ID | Title | Rows | Size | Priority | Dependencies | Joseph components |
|---|---|---|---|---|---|---|
| G-WP12 | Unified Settings page: General (language, folders/scripts, theme, font, logos, large numbers, cache, startup), Chart, Drawings, Data providers, Keyboard, Notifications, Export and import, About (version, updates, What's new, notes, source) | G-75, G-83, G-95, G-97 to G-109 | L | P1 | content from other areas for Chart/Data/Notifications/Transfer | `JT/features/settings/*` (new), desktop commands |

#### P1-m Platform safety: migrations, supply chain, updates, export/import

WP-H1 blocks safe schema changes for nearly every other package that adds fields.

| ID | Title | Rows | Size | Priority | Dependencies | Joseph components |
|---|---|---|---|---|---|---|
| WP-H1 | Versioned DB migrations with a "newer schema" guard and ladder tests (Python + Rust in step) | H-02, H-03, H-04 | L | P1 | Blocks safe schema changes and the cutover rollback | crates/market-store, crates/execution-engine/storage, joseph-*/platform/db.py, tools/*_compat.py |
| WP-H11 | Rust supply chain: cargo-deny (licences, advisories, yanked, targets), cargo audit with a reasoned ignore list, Rust notices generator, licences in packages, `--licenses` | H-58, H-84, H-93, H-94, H-98 | M | P1 | — (MIT release condition in the proposal) | new deny.toml, security.yml, tools/, crates/terminal-desktop main.rs, /notices page |
| WP-H4 | Desktop update UX: real startup check, an in-window "Update available" button, progress and steps, plain errors with Try again, What's new | H-42, H-44, H-45, H-46, H-47, H-53 | M | P1 | — | crates/terminal-desktop/src/{app.rs,update}, desktop-ui, apps/web composition/desktop-bridge.ts |
| WP-H2 | Full setup export and import: item picker, scripts and templates in the bundle, merge or replace, pre-import inspection, backup before import, busy state | H-18, H-19, H-20, H-21, H-22, H-25, H-26, H-41 | L | P1 | Needs server APIs to export and import alerts, scripts and paper accounts per tenant | terminal-shell/persistence.ts, features/shell/workspace-files.ts, Market alerts/scripts routers, Execution paper accounts |

### Tier 2 (P2): parity features

#### P2-a Chart types and transformed bars

| ID | Title | Rows | Size | Priority | Dependencies | Joseph components |
|---|---|---|---|---|---|---|
| WP-A1 | Simple chart types and style favourites — the six variant styles landed 2026-12-22 (A-02, A-05, A-06, A-08, A-09, A-10); style favourites (A-19) remain | A-02, A-05, A-06, A-08, A-09, A-10, A-19 | M | P2 | `ChartType` contract change (JSON Schema, generated TS, Rust contracts, Python models, migration) | contracts, chart-core LWC adapter, top-bar, Rust shell chart-core |
| WP-A2 | Transformed chart types — Renko, kagi, line break and point & figure landed 2026-12-22 (A-12..A-15) with a style-settings surface (A-16 partial); studies still run on the raw bars (A-17) | A-12..A-18 | L | P2 | WP-A1, WP-A5 (settings); engine must run studies/strategies on transformed bars | chart-core transforms, Market scripts API, python-studies |

#### P2-b Compare, formula symbols, layouts and multi-chart

WP-A9 and WP-D19 share the analytic-series API; custom intervals in WP-D19 merge with WP-A3.

| ID | Title | Rows | Size | Priority | Dependencies | Joseph components |
|---|---|---|---|---|---|---|
| WP-A9 | Compare modes and formula symbols | A-45..A-50 | L | P2 | Market analytic series API joining legs (proposal "第三批: 公式商品"); search support | contracts, market-engine, chart-core (extra scales/panes), compare-menu, instrument-selector |
| WP-D19 | Custom intervals and formula symbols | D-65, D-66 | L | P2 | Contracts timeframe change; Charts area | contracts Timeframe, market-core aggregate.rs, analysis-series API |
| WP-A7 | Named layouts and template portability | A-69, A-70, A-73, A-74 | M | P2 | WP-A6; tenant-scoped layout API | persistence, templates, workspace-files, layout menu |
| WP-A8 | Multi-chart completion | A-60, A-61, A-62, A-65, A-66 | M | P2 | `LayoutId` contract values | terminal-shell workspace/layout-sizes, chart-grid, chart-pane, keymap |
| WP-A11 | Legend, object tree, context and scale menus | A-35, A-92..A-94, A-96, A-99, A-100 | M | P2 | WP-A5 (chart settings entry), alerts dialog at price | python-studies legend, objects-panel, chart-grid menu, chart-core pane sizes |

#### P2-c Sessions, time zones, extended hours and corporate events on the chart

WP-A10, WP-D9 and WP-E13 are one events pipeline (API, chart marks, calendar tab).

| ID | Title | Rows | Size | Priority | Dependencies | Joseph components |
|---|---|---|---|---|---|---|
| WP-A10 | Time zone, sessions and corporate data on chart | A-43, A-83..A-87 | L | P2 | Provider data: Yahoo `includePrePost`, IBKR/Alpaca ext hours, corporate events, funding | market-feeds, contracts, chart-core time-scale, chart-pane legend |
| WP-D6 | Extended hours (EXT): session mode, Alpaca/Yahoo bars, legend pre/after price | D-24..D-26 | M | P2 | Contracts change (session mode) | contracts, alpaca.py/alpaca.rs, yahoo/chart.rs, market-core calendar (us_extended), chart-pane legend |
| WP-D9 | Corporate events: dividends, splits and earnings markers, ADJ toggle | D-57..D-59, D-90 | M | P2 | Yahoo opt-in or other events source | new `/v1/corporate-actions` (Rust and Python), yahoo/corporate.rs, chart-core markers, chart settings |
| WP-E13 | Corporate events: dividends, splits and earnings (Yahoo and Nasdaq) API; Calendar stock tab; D/S/E chart marks; agent read | E-93–E-97 | M | P2 | Yahoo opt-in or a provider key | crates/market-feeds/src/yahoo (corporate.rs, earnings), market-engine route, chart-core marks, MCP |
| G-WP22 | Time zone picker (Exchange/UTC/local/city) in the clock and chart settings; lakh/crore numbers per market | G-100, G-102 | S | P2 | — | `chart-core` time-scale, `JT/shell/format.ts` |

#### P2-d Exchange calendars and the calendar widget

WP-D10 (economic calendar) merges into WP-E12.

| ID | Title | Rows | Size | Priority | Dependencies | Joseph components |
|---|---|---|---|---|---|---|
| WP-D7 | 13 more exchange calendars plus lunch breaks, half days, named holidays, forward generator | D-69..D-76, D-78..D-85 | L | P2 | exchange_calendars (Apache-2.0) data via a generator script | market-core calendar.rs and calendar_data, Python sessions.py, api/calendars.rs, contracts sessions.ts EXCHANGE_HOURS/CalendarId |
| WP-D8 | India special sessions and BSE | D-28, D-63, D-68 | M | P2 | Upstox key for exact sessions (NSE terms forbid scraping) | calendar.rs XNSE, xnse.json, yahoo/symbols.rs, chart data-gap notice |
| WP-E12 | Calendar widget: market picker, Upcoming / Holidays tabs from sessions API, early closes and special sessions, bundled economic releases with impact and countdown | E-85–E-92 | M | P2 | Exchange calendars beyond XNYS/XNSE/XTAI (markets area); Muhurat sessions | new features/calendar, crates/market-core calendar_data, an economic-release table in market-core, contracts |

#### P2-e Drawing extras

| ID | Title | Rows | Size | Priority | Dependencies | Joseph components |
|---|---|---|---|---|---|---|
| WP-B3 | Exact coordinates: chart time zone, bar-open snapping, per-tool price/time fields, inline price for horizontal line/ray, for all tools | B-74, B-75 | S | P2 | Chart time-zone setting (charts area) | reference-settings.tsx, drawing-style-bar.tsx, drawing-core |
| WP-B5 | Visibility on intervals: contract field, migration, renderer and hit-test filter, panel with quick picks, object-tree dimming | B-87..B-89 | M | P2 | Contract change (`DrawingDocument`), Rust drawing-core parity | jt/contracts schema, drawing-core, drawing-style-bar.tsx, objects-panel.tsx, crates/drawing-core |
| WP-B6 | Defaults and templates: star "use for new drawings", Settings → Drawings page, named templates with Keep text, Reset to default, export/import | B-83..B-86 (+ "keep for new Fibs" in B-70) | M | P2 | Template storage (terminal-shell persistence) | terminal-shell templates and persistence, drawing-tools `defaultStyle`, style bar, settings UI |
| WP-B7 | Toolbar modes and bulk actions: stay in drawing mode (wire `stickyTools`), lock/hide-all as modes that keep per-drawing flags, Remove-all menu plus chart right-click Remove drawings, price-scale "+ Draw horizontal line" | B-54..B-57, B-95 | S | P2 | Chart context menu (charts area) | drawing-toolbar.tsx, chart-pane.tsx, drawing-feature.ts |
| WP-B12 | Script drawing fidelity: label styles, sizes, alignment, tooltips, line arrow styles, box borders and extend, width | B-97 | M | P2 | Needs the Pine engine and script visual contract fields | web/shell/python-painter.ts, jt/contracts ScriptVisual |

#### P2-f Indicator extras

| ID | Title | Rows | Size | Priority | Dependencies | Joseph components |
|---|---|---|---|---|---|---|
| C-WP2 | Visible-range and second-symbol built-ins — C-45's engine half is proven (indicator-correlation guest + engine test); its catalog entry still needs a Python-side decision; C-42's visible-range refeed remains | C-42, C-45 | M | P2 | C-WP1; second-series request for `correlation` (baseline "Open") | `rust_indicators.py`, script requests, `web/shell/python-studies.tsx` (refeed on range change) |
| C-WP4 | Saved defaults and indicator templates (+ star to top bar, JSON) | C-07, C-08, C-20, C-21 | M | P2 | C-WP3 | `terminal-shell` templates/persistence, `top-bar.tsx`, `templates-menu.tsx` |
| C-WP5 | Richer inputs: inline/active/display/confirm, time/timeframe/session/textarea/price/symbol kinds, arrow stepping, interactive time/price markers | C-10..C-12, C-27 | L | P2 | `joseph_script.Input` + Rust SDK declaration; Pine port | `joseph_script/__init__.py`, `script-sdk/declare.rs`, settings dialog, `chart-core` overlay |
| C-WP6 | Indicators on indicators | C-13 | M | P2 | C-WP3; batch runs ordered by dependency | `python-studies.tsx`, `/v1/scripts` batch run, schema |
| C-WP7 | Legend/runtime polish: spinner, values, tick-driven forming bar, long-name ellipsis | C-06, C-23, C-24, C-26 | M | P2 | Streaming study API using `Study::checkpoint` | `python-studies.tsx`, `crates/market-engine` scripts, styles |
| C-WP23 | Alerts from on-chart study plots / alertconditions | C-77 | M | P2 | Alerts area | alert manager, alert jobs |

#### P2-g Editor extras and more script runtimes

| ID | Title | Rows | Size | Priority | Dependencies | Joseph components |
|---|---|---|---|---|---|---|
| C-WP9 | Explorer: folders, rename (with on-chart follow-up), duplicate, move, keyboard ops, copy built-ins | C-48..C-51, C-63 | M | P2 | Script store needs folders + rename/alias of slugs | `me/scripts/repository.py`, `/v1/scripts` API, editor |
| C-WP11 | Completions (Python `joseph_script`, Rust SDK; Pine later) | C-61 | M | P2 | C-WP8 | editor, SDK metadata export |
| C-WP14 | Python runtime extras: numpy/pandas in runner image, `Bars.df()`; Docker runtime on by default | C-69, C-70 | S | P2 | Image size/security review | `script-runner/Dockerfile`, `joseph_script`, deploy |
| C-WP15 | Rust user scripts from the Terminal (editor, build sandbox, API) — landed 2026-12-22 (C-76) | C-76 | L | P2 | baseline "Open" items | `crates/script-runner`, `guest_build.rs`, `/v1/scripts`, editor |

#### P2-h Strategy marks, equity chart and Strategy Lab

| ID | Title | Rows | Size | Priority | Dependencies | Joseph components |
|---|---|---|---|---|---|---|
| WP-A14 | Strategy trade marks | A-110..A-112 | M | P2 | Strategy result fills must carry signal id, comment, qty, links | python-painter, strategy properties, scripts contract |
| C-WP19 | Equity chart (B&H, drawdown, %/money, log, zoom stats, click-to-bar, span switch, colours) | C-86..C-92 | M | P2 | C-WP18 | `web/features/strategy`, chart-core |
| C-WP21 | Strategy Lab: optimizer (grid/random/Bayesian), objectives, heatmap, apply, walk-forward, Monte Carlo, portfolio, export, seed, job/progress/stop, persistence | C-116..C-129 | L | P2 | C-WP18 (metrics), Job API with cancel, watchlists API for portfolio | new `quant` crate, market-engine jobs, new Terminal feature |

#### P2-i Keyed and extra data providers, keys and logos

Each provider needs the user's or operator's key.

| ID | Title | Rows | Size | Priority | Dependencies | Joseph components |
|---|---|---|---|---|---|---|
| WP-D16 | Data-provider key settings, validation, refetch on save, keychain/vault | D-110..D-113 | M | P2 | Maintainer decision on in-app or tenant keys; execution vault reuse | Market config, new settings UI, credentials.rs, catalog refresher trigger, terminal-desktop keychain |
| WP-D12 | OANDA provider (forex, CFDs, metals, account instruments in search) | D-30..D-32, D-37 | M | P2 | User OANDA key; WP-D16 for key entry | new market-feeds `oanda.rs` + Python adapter, contracts venue `oanda` |
| WP-D13 | Upstox charts (NSE/BSE history and live) | D-29 | M | P2 | Upstox token | market-feeds/upstox.rs, Rust router, XNSE calendar |
| WP-D21 | Logos: coins, companies, commodity icons, flags, tokenized stocks, HIP-3 stand-ins | D-106..D-109 | M | P2 | Licence review (web3icons and cryptocurrency-icons MIT, flag-icons MIT, logoapi.sh terms) | new Market logo endpoint and cache, terminal search, watchlist, legend, heatmap render.ts |

#### P2-j Market analysis: fundamentals, market and index charts, custom indices, seasonality

Fundamentals (WP-E3) feed Valuation charts and index boards.

| ID | Title | Rows | Size | Priority | Dependencies | Joseph components |
|---|---|---|---|---|---|---|
| WP-E3 | Fundamentals provider: float and total shares, cap, P/E, EV/EBITDA, revenue growth, margins (Yahoo `quoteSummary`, cookie+crumb) and a Market API | E-28, E-37, E-43, E-44 | M | P2 | Yahoo opt-in (`JOSEPH_YAHOO_ENABLED`) or a licensed provider key | **Data layer landed 2026-12-22** (`66512ef7`, `9b01240d`): `crates/market-feeds/src/yahoo/fundamentals.rs`, `/v1/fundamentals` in both services, `market_get_fundamentals`. Remaining: the Valuation chart and index-board UI (WP-E4) that consume it |
| WP-E4 | Market and index charts: one analysis module (Set/Item), picker, period gating, Performance, Leaders, Returns, Rotation, Correlation, Valuation, Contribution, All; heatmap boards carry about 13 months of member closes and sector baskets | E-21–E-33 | L | P2 | WP-E3 for Valuation; contract change to `/v1/heatmap` | shell/heatmap (new charts dir), contracts heatmap schema, heatmap_us/nifty/binance boards, crates/market-feeds overview |
| WP-E5 | Overview correctness: sector change from start-of-period caps, stale-age warning, extended-hours chip and card price, market-hours refresh, a chart path for NIFTY tiles, shared quote store with the watchlist | E-05, E-08, E-11, E-13–E-15, E-18 (logos via WP-D21), E-20 | M | P2 | Yahoo NSE chart path in Market (baseline "Open") | shell/heatmap/heatmap-view.tsx, data.ts, tooltip.tsx; heatmap_nifty.py; watchlist-panel.tsx; a quote store in composition/runtime |
| WP-E6 | Custom index engine: segments and units, base 1000, divisor continuity, 1 Apr / 1 Oct and on-demand rebalance, joins after listing, split rescale, leave-out; served as synthetic `CUSTOM:` instruments for candles, stream, alerts and scripts | E-38–E-42, E-59e | L | P2 | WP-E3; synthetic or formula instruments in Market (shared with the formula-symbol area) | crates/market-core, crates/market-engine (+Python Market), market-store (tenant-owned index definitions, PostgreSQL), contracts |
| WP-E7 | Indices UI: tab, cards, editor (search, add a watchlist), KPI strip, members table and treemap, Compare, map of every index, search, live updates, open-first loading, export/import, MCP tools | E-34–E-36, E-43–E-54 | L | P2 | WP-E6, WP-E4 (charts), WP-E1 (add a watchlist) | new features/indices, shell/heatmap treemap reuse, workspace-files, market-mcp |
| WP-E8 | Seasonality tab: fix the 10-column truncation; bottom tab with tinted table, Year, Average, rises/falls, years slider (up to 50), chart view with daily lines, average and hover; agent read | E-55–E-59c, E-59f | M | P2 (truncation fix P1, S) | Monthly and daily candles (existing `/v1/candles`) | rust_indicators.py:276-278, crates/indicators charted.rs or series profile, new features/seasonality, MCP |

#### P2-k Watchlist extras and hotlists

| ID | Title | Rows | Size | Priority | Dependencies | Joseph components |
|---|---|---|---|---|---|---|
| WP-E2 | Watchlist flags: 7 colours, per-colour lists, export/import, notched shape | E-67–E-69a | S | P2 | WP-E1 | features/watchlist, features/shell/workspace-files.ts (export/import) |
| WP-E9 | Watchlist data: star and Shift+Enter in symbol search, US pre/post-market prices, row virtualisation, delisted-pair successor | E-70, E-73, E-74, E-76 | M | P2 | Extended-hours quotes in snapshots (chart EXT area) | shell/instrument-selector.tsx, features/watchlist, contracts MarketSnapshot |
| WP-E10 | Hotlists widget and a movers API (Binance 24h tickers, Yahoo screeners, NIFTY 50 quotes) | E-77–E-80 | M | P2 | Yahoo opt-in for US/India | new features/hotlists, crates/market-feeds, market-engine route, contracts |

#### P2-l Paper trading extras and order types

| ID | Title | Rows | Size | Priority | Dependencies | Joseph components |
|---|---|---|---|---|---|---|
| WP-F2 | Paper account summary and FX: balance, realized and unrealized totals, margin in use, buying power; FX-converted P&L across currencies | F-04, F-11 | M | P2 | A live FX source from the market engine | `EX/adapters/paper.py`, `AccountSummary` contract, accounts-view |
| WP-F5 | Trailing stop order type end to end (contract, risk, OMS, paper simulator, venue capability, ticket, chart line that moves) | F-17 | L | P2 | Contract change in both engines; venue support matrix for live | contracts (OpenAPI/JSON Schema), `EX/domain/enums`, `EX/oms`, `EX/adapters/paper.py`, `crates/execution-*`, `CT/intent-builder.ts`, `CT/overlays.ts` |
| WP-F6 | Brackets for stocks and ETFs on paper (software-managed SL/TP) | F-18 | M | P2 | Broker capability rules; paper cash account | `EX/oms/service.py`, `CT/equity.ts`, order ticket |

#### P2-m Order flow (DOM)

The books already stream in both Market services; the depth-ladder UI (WP-F9) landed 2026-12-22, leaving the public-trades stream, tick grouping and the value/coin toggle.

| ID | Title | Rows | Size | Priority | Dependencies | Joseph components |
|---|---|---|---|---|---|---|
| WP-F8 | Public trades live stream (per venue) | F-37 | M | P2 | Venue WS trade channels; market-feeds | `crates/market-feeds`, `crates/market-engine/src/api/stream.rs`, Python `ME/market_data` twin, contracts |
| WP-F9 | Order flow panel UI: Book tab (grouping, cumulative, spread), status and unsupported states, value/coin toggle, demo book — landed 2026-12-22 except tick grouping (F-33) and the value/coin toggle (F-41) | F-27..F-30, F-32..F-34, F-41, F-48, F-49 | L | P2 | Existing `/v1/market/orderbook` + `orderbook` stream | new `JT/features/order-flow`, feature-registry slot, contracts client, chart-core-free canvas or table |
| WP-F10 | Delta tab and DOM ladder (still ladder, Sold/Bought, Change, Total, B−S, auto-center, big orders, reset traded) | F-35..F-40 | L | P2 | WP-F8, WP-F9 | `JT/features/order-flow` |
| WP-F11 | Trade from the ladder: click to place limit or stop, preview, size, own orders with × cancel, avg marker, footer close and cancel-all-on-symbol, pause when stale | F-42..F-47 | M | P2 | WP-F10; existing preview/confirm intent flow (Paper by default; LIVE gates apply) | `JT/features/order-flow`, `CT/intent-builder.ts`, execution client (batch cancel per symbol may need a new endpoint) |

#### P2-n More alert conditions and delivery status

| ID | Title | Rows | Size | Priority | Dependencies | Joseph components |
|---|---|---|---|---|---|---|
| WP-F15 | Drawn-line alerts (trend line or ray follows its slope; alert follows the drawing on edit) | F-53 | M | P2 | Drawings stored server-side or sent with the job; WP-F12 | `packages/drawing-core`, `ME` alert job condition type, `crates/market-engine/src/alerts` |
| WP-F16 | Indicator-plot alerts for built-in indicators (plot vs price or value, two-level Watch picker) | F-54 | M | P2 | Indicator catalog (102 IDs) runnable in jobs | `ME/scripts`, `crates/indicators`, alert-manager |
| WP-F17 | Watchlist alerts (≤ 100 symbols, follow membership, per-symbol state, name the symbol) | F-57 | M | P2 | Server-side watchlists (or a symbol list stored on the job); WP-F12 | `ME/scripts/jobs.py`, watchlist store, alert-manager |
| WP-F19 | Delivery failure surfacing: per destination and per alert, last error until success; delete all alerts; clear history; fired-while-away summary | F-68, F-70, F-95, F-100 | S | P2 | New read endpoint over the outbox by job or subscription | `ME/alerts/adapters/sql.py`, `ME/api/routers/alerts.py`, Rust twin, alert-manager, alerts-panel |

#### P2-o Agent extras

| ID | Title | Rows | Size | Priority | Dependencies | Joseph components |
|---|---|---|---|---|---|---|
| G-WP4 | Accounts, sign-in and install: discover `~/.claude-*`/`~/.codex-*`, pass `CLAUDE_CONFIG_DIR`/`CODEX_HOME`; auth status check; copyable login command; install links; keep env-var sign-ins (allowlist `ANTHROPIC_*`, `CLAUDE_CODE_USE_BEDROCK/VERTEX`, `AWS_*`, `GOOGLE_*` …) | G-07, G-08, G-09 | M | P2 | G-WP1 | `agent.rs` `PASSED_ENV`, settings |
| G-WP5 | Models, effort and usage: model lists from CLIs, effort slider, usage meters (5 h/weekly), per-chat token/cost table | G-19 to G-23 | M | P2 | G-WP1, G-WP2 | agent panel |
| G-WP8 | Agent tools that need new platform features: watchlists API, screener-tab state, strategy settings, Strategy Lab, paper accounts CRUD, price alerts, calendar corporate events, order-flow delta/trades, seasonality, custom indices | G-52 to G-57, G-59 to G-61, G-63 | L | P2 | each underlying feature (other areas) | Market/Execution APIs + MCP catalog regen |

#### P2-p Appearance, languages and onboarding

| ID | Title | Rows | Size | Priority | Dependencies | Joseph components |
|---|---|---|---|---|---|---|
| G-WP10 | Themes: 5 more pairs as token sets, theme gallery cards, crossfade (reduced-motion aware), Tern palette option | G-67 to G-75 | M | P2 | settings page (G-WP12) for the gallery | `JT/styles/tokens.css`, `runtime.ts` theme store (widen to theme ids), top bar |
| G-WP14 | i18n: catalog framework (English key, ICU/gettext, lazy load), locale-aware dates/numbers and chart locale, picker + system default, CI stale/untranslated checks, agent/API strings stay English; 9 catalogs (+ zh-TW if confirmed) | G-82, G-83, G-85 to G-94 | L | P2 | G-WP12 for the picker | all `JT` UI strings, `chart-core` LWC locale, desktop-ui |
| G-WP17 | Onboarding (Begin → markets → seeded watchlists → first chart) for new users/workspaces | G-130 to G-132 | M | P2 | watchlist API | `JT` shell, workspace/watchlist stores |

#### P2-q Desktop lifecycle, distribution and release

G-WP19, WP-F21 and the autostart part of WP-H12 are the same change.

| ID | Title | Rows | Size | Priority | Dependencies | Joseph components |
|---|---|---|---|---|---|---|
| G-WP19 | Open at login (desktop autostart) | G-96 | S | P2 | — | `crates/terminal-desktop` (tauri-plugin-autostart), settings |
| WP-H12 | Desktop CLI and lifecycle: `--version`, `--help`, `--data-dir`, `--demo` (runtime DEMO with separate storage), fatal-error dialog, open at login, diagnostics log | H-05, H-09, H-11, H-55, H-57, H-59 | M | P2 | DEMO runtime switch in composition/env.ts | crates/terminal-desktop/src/{main,app,settings}.rs, apps/web composition |
| WP-H3 | User backups: daily snapshot of local Terminal state (and per-tenant server export), keeping 7 days, restore UI | H-08 | M | P2 | WP-H2 format | terminal-shell, desktop app data dir |
| WP-H5 | Robust update download: timeouts, ranged resume, retries, fault-injection tests | H-48, H-108 | M | P2 | — | update/mod.rs, tests/update_trial.rs |
| WP-H6 | LAN handoff hardening and reach: LAN-only addresses, UDP discovery, Windows Firewall helper, macOS Local Network key, handoff from the Terminal settings | H-28, H-29, H-30, H-39, H-40 | M | P2 | — | handoff.rs, app.rs, tauri.conf.json (Info.plist), apps/web shell |
| WP-H8 | Installers and distribution: install.sh and install.ps1 with SHA256SUMS, version pin, uninstall keeping data, retries; SHA256SUMS asset; installer CI | H-60 to H-65, H-62, H-95, H-109, H-125 | M | P2 | Release workflow (WP-H10) | new install.sh, install.ps1, desktop.yml, README |
| WP-H9 | Platform coverage: Linux ARM64, macOS universal, Windows ARM64, per-user Windows installer, portable zip and tarball, AppImage launcher entry, small icons | H-66, H-67, H-68, H-70, H-71, H-72, H-73, H-80 | L | P2 | ARM runners; update targets in the manifest | tauri.conf.json, desktop.yml, update/package.rs |
| WP-H10 | Release pipeline: CHANGELOG, notes cut from it, tag-driven desktop release tied to the platform version | H-95, H-96, H-97, H-123 | S | P2 | — | .github/workflows/{ci-cd,desktop}.yml, docs/CI_CD.md |

#### P2-r Test infrastructure and performance budgets

| ID | Title | Rows | Size | Priority | Dependencies | Joseph components |
|---|---|---|---|---|---|---|
| WP-H15 | Test infrastructure: UI monkey soak, fuzzers for feeds, import and handoff frames, visual comparison, second-source cross-checks, private corpus env | H-102, H-103, H-104, H-105, H-107 | M | P2 | — | apps/web/e2e, crates/*/tests, tools/ |
| WP-H16 | Client performance budgets: chart frame-time bench, script and indicator benches with budgets in CI, stream redraw cap, list virtualization | H-112, H-113, H-114, H-116, H-117 | M | P2 | — | chart-core, crates/indicators, script-runner, watchlist/screener panels |

### Tier 3 (P3): completeness and polish

#### P3-a Chart and drawing polish

| ID | Title | Rows | Size | Priority | Dependencies | Joseph components |
|---|---|---|---|---|---|---|
| WP-A12 | Replay completion | A-103..A-105 | S | P3 | Strategy results with fill times (exists) | replay.ts, replay-bar, strategy-preview |
| WP-A13 | Snapshot completion | A-107, A-108 | S | P3 | — | chart-tools-feature |
| WP-A16 | Interactive script inputs on chart | A-114 | M | P3 | Script input schema for time/price points with confirm (scripts area) | indicator-settings-dialog, chart-core canvas layer |
| WP-A17 | Shell polish | A-117, A-118, A-119 | S | P3 | — | chart-pane, keymap, CSS |
| WP-B9 | Favourites bar parity: fold, drag-reorder, toolbar show/hide toggle, seeded defaults, style-bar collision avoidance | B-48..B-51 | S | P3 | — | web/shell/drawing-favorites.tsx, drawing-toolbar.tsx |
| WP-B10 | Text tool resize and rotate handles with angle snapping | B-81 | S | P3 | WP-B2 text model | drawing-tools/text, drawing-core |
| WP-B11 | Pattern completeness: ABCD AB=CD projection, H&S measured target | B-22, B-24 | S | P3 | — | drawing-tools abcd-pattern, head-and-shoulders, patterns.ts |

#### P3-b Scripting extras

| ID | Title | Rows | Size | Priority | Dependencies | Joseph components |
|---|---|---|---|---|---|---|
| C-WP12 | Debugger (per-bar variables) | C-62 | L | P3 | C-WP8; Pine engine for Pine | runner trace mode, editor Debug tab, chart crosshair sync |
| C-WP13 | Local scripts folder + external-editor reload (desktop) | C-65, C-66 | M | P3 | Tauri desktop file watch; tenant sync | `crates/terminal-desktop`, `/v1/scripts` |
| C-WP17 | Live-bar strategy semantics: `calc_on_every_tick`, `calc_on_order_fills` | C-106, C-107 | M | P3 | C-WP16; Pine engine; ADR-0003 (signals only on final bars) | runner, activations |
| C-WP24 | MPL attribution mechanism for bundled Pine libraries | C-46 | S | P3 | Pine port | `docs/reports/LICENSING_REPORT.md`, NOTICE |

#### P3-c More data sources

WP-D20 stays deferred until the maintainer asks (F&O decision 2026-11-23).

| ID | Title | Rows | Size | Priority | Dependencies | Joseph components |
|---|---|---|---|---|---|---|
| WP-D10 | Economic calendar widget (rate decisions, US macro, holidays, per-stock events) | D-84, D-87..D-90 | M | P3 | WP-D7, WP-D9 | new feature `features/calendar`, bundled schedule in market-core |
| WP-D11 | NY Fed EFFR with target band | D-52 | S | P3 | NY Fed terms notice | new market-feeds `nyfed.rs` (or FRED series), treasury venue rate type, chart band overlay |
| WP-D14 | IBKR market data (US and non-US listings, EXT) | D-33..D-35 | L | P3 | IB Gateway with market-data subscriptions; WP-D6, WP-D7 | execution-brokers IBKR protocol reuse, new market-feeds `ibkr.rs`, search |
| WP-D15 | B3 Brazil | D-53, D-54, D-81 | M | P3 | WP-D4, WP-D7 | yahoo/symbols.rs, bundled list and generator, calendar |
| WP-D18 | Data robustness: delisted successor, host fallbacks, per-bar HL tick, cache controls, parser fuzzing | D-11, D-18, D-20, D-121, D-124 | M | P3 | None | registry and catalog, binance/okx clients, hyperliquid adapters, market-store, new fuzz targets |
| WP-D20 | Futures: commodities, E-minis, ZQ (deferred by maintainer decision 2026-11-23, build only when asked) | D-38..D-40 | M | P3 | Maintainer go-ahead; Yahoo opt-in | contracts MarketType `future` for index/commodity, yahoo/symbols.rs, Futures tab |

#### P3-d News and side-panel widgets

| ID | Title | Rows | Size | Priority | Dependencies | Joseph components |
|---|---|---|---|---|---|---|
| WP-E11 | News widget and a server-side news API (Google News, Yahoo, RSS, dedupe, mention filter, safe links) | E-81–E-84, E-80 | M | P3 | Outbound fetch allowed from Market; per-tenant rate limits | new features/news, Market service (Rust or Python), contracts |
| WP-E14 | Side-panel completeness: indicators in the Object tree, a notification centre with unread badge and Clear all, widget set parity | E-98, E-101, E-104 | S | P3 | — | features/drawing/objects-panel.tsx, features/alerts, shell/chrome.tsx, slot-host |

#### P3-e Trading and alert extras

| ID | Title | Rows | Size | Priority | Dependencies | Joseph components |
|---|---|---|---|---|---|---|
| WP-F3 | Paper margin call (liquidate below a maintenance level) with notification | F-08 | M | P3 | WP-F1 leverage settings | `EX/adapters/paper.py`, `crates/execution-core` paper venue |
| WP-F20 | Webhook custom body (send the user message as JSON or text) | F-90 | S | P3 | WP-F13 | `ME/alerts/adapters/channels.py`, Rust `crates/market-engine/src/alerts/channels.rs` |
| WP-F21 | Desktop autostart at login | F-102 | S | P3 | tauri-plugin-autostart | `crates/terminal-desktop` |

#### P3-f Proxy support

One package across the services, the desktop and the agent relay.

| ID | Title | Rows | Size | Priority | Dependencies | Joseph components |
|---|---|---|---|---|---|---|
| WP-D17 | Proxy support (typed and system, notice, agent relay) | D-114..D-117 | M | P3 | reqwest `socks` feature, WS proxy dial, httpx[socks] | market-feeds http.rs/ws.rs, adapters/http.py/ws.py, terminal-desktop (system proxy, agent bridge), notice UI |
| G-WP9 | Agent proxy relay: proxy settings (http/socks5, system proxy) + 127.0.0.1 relay with one-time token for the CLIs only | G-34 | M | P3 | proxy support in the data area; G-WP1 | `crates/terminal-desktop` |
| WP-H14 | Proxy support: settings field (http/socks5), OS proxy detection with fallback, WebSocket coverage, notice when down, password in keychain/vault, agent relay | H-13 to H-17 | L | P3 | Per-tenant vs operator scope decision for a hosted service | crates/market-feeds/http.rs, market-engine, terminal-desktop agent.rs, Terminal settings |

#### P3-g Agent, appearance and diagnostics extras

| ID | Title | Rows | Size | Priority | Dependencies | Joseph components |
|---|---|---|---|---|---|---|
| G-WP6 | Antigravity ACP client (`agy acp`), terms-compliant (no token use, GEMINI_API_KEY only), `agy usage` meter | G-04, G-22 | M | P3 | G-WP1 | `crates/terminal-desktop` |
| G-WP11 | User chart colours scoped per theme | G-77 | M | P3 | chart-settings colours (chart area) | `TS/workspace.ts`, chart-core theme |
| G-WP13 | Fonts: bundle 9 fonts (OFL notices), picker with live preview | G-78 | S | P3 | G-WP12 | `JT/app/layout.tsx` next/font, tokens |
| G-WP18 | What's New after a new version (web deploy and desktop update), release-notes registry | G-133 | S | P3 | — | `JT`, desktop updater |
| G-WP20 | Toasts and motion polish: top-right, hover-to-keep, click target, close; ease-out for dialogs/tooltips | G-80, G-135, G-136 | S | P3 | — | `JT/shell/chrome.tsx`, `shell.css` |
| G-WP21 | Diagnostics: breadcrumbs, long-task/stall watchdog, error log export (≤ 2 MB) | G-134 | S | P3 | — | `JT/composition`, desktop |

#### P3-h Nearby devices, dev install, generators, website and docs

| ID | Title | Rows | Size | Priority | Dependencies | Joseph components |
|---|---|---|---|---|---|---|
| WP-H7 | Nearby devices: pairing with a SAS code, trusted devices list, radar, sealed probes, Noise IK, consent popup, Findable toggle | H-32 to H-37 | L | P3 | WP-H6, WP-H2 | new crates/terminal-desktop/src/nearby.rs, desktop-ui, Terminal settings |
| WP-H13 | Dev side-by-side install ("Joseph Dev") with its own identifier, data and keychain, no self-update | H-07, H-77 | S | P3 | — | tauri.conf.json (config overlay), keychain.rs, tools/dev-install.sh |
| WP-H17 | Repo hygiene and docs: CONTRIBUTING, privacy rule and home-path leak check, README "Your data" and Install, UI guide, metrics doc | H-85, H-118, H-120, H-122, H-124, H-127 | S | P3 | WP-H8 for Install | root docs, .gitleaks.toml or tools/check-leaks.sh |
| WP-H18 | Generators for assets and data: exchange holidays for more venues, logos, commodity icons, B3 list, i18n fonts | H-78, H-79, H-81, H-82, H-83 | M | P3 | Markets/i18n areas decide the scope | tools/, crates/market-core/calendar_data |
| WP-H19 | Website and Pages deploy with reproducible screenshots and a link card | H-86, H-87, H-88, H-89 | M | P3 | Install lines (WP-H8) | new site/, .github/workflows/pages.yml |
| WP-H20 | Smaller desktop gaps: plain message when the location cannot be updated, verified in-place MSI upgrade and uninstall that keeps data, cross-OS CI on push | H-51, H-64, H-73, H-91 | S | P3 | — | update/package.rs, desktop.yml, rust-migration.yml |

## 3. Docs that disagree with the code

### Highlights

Claims in the proposal, the baseline and the status docs that the code does not support. The per-area lists
after this table hold every finding with its evidence.

| # | Doc claim | What the code shows |
| --- | --- | --- |
| 1 | `docs/migration/OPENTERN_RUST_BASELINE.md:101` (stage 4): `joseph-indicators` implements the 102 baseline IDs, exposed as `builtin:rust-<id>` | True for the crate (`crates/indicators/tests/registry.rs:15-129`). Users don't get them: the catalog flag is off by default (`joseph-market-engine/src/joseph/platform/config.py:805`) and the default image lacks the `rust` extra, so the Terminal shows 9 Python built-ins. `correlation` is never exposed, and table outputs are cut to 10 columns (`scripts/builtin/rust_indicators.py:278`). |
| 2 | `OPENTERN_RUST_BASELINE.md:98` (stage 1): the live smoke read "Binance, Bybit and OKX spot and perpetuals" | The feeds work, but Binance spot and OKX perpetuals are in neither catalogue (`crates/market-feeds/src/listings/binance.rs:1-3`, `listings/okx.rs:37`), so users cannot open them. |
| 3 | Proposal line 216: first-batch perpetuals carry funding | Bybit funding is never read (`bybit_ticker.rs:120` `funding: None`), and OKX has no perpetual listing. |
| 4 | `OPENTERN_RUST_BASELINE.md:100,102`: order books for nine venues in both Market services | **Superseded 2026-12-21/22**: the product Terminal grew the order-flow depth ladder (`74f269ec`; tick grouping and the value/coin toggle remain open — the study's WP-F10/F11 sub-features), and `docs/FEATURE_STATUS.md` no longer claims "No crypto order-book streams". |
| 5 | `OPENTERN_RUST_BASELINE.md:103` (stage 6, "Engineering largely done"): the Terminal uses the desktop commands through `__JOSEPH_DESKTOP__` | Only the file dialogs and `desktop_info` are used. The Terminal never calls the handoff commands. `docs/migration/DESKTOP.md:212-213` advertises a startup update check that nothing runs (`crates/terminal-desktop/src/settings.rs:33`; `app.rs:392`). |
| 6 | Proposal lines 21-76 (實作進度) and baseline stage 6 | Measured against OpenTern's desktop features (nearby devices, autostart, `--demo`, `--licenses`, What's New, backups, installers, ARM64 and universal builds), "largely done" does not hold. Most of these are not listed as Open. |
| 7 | Proposal line 321: six theme pairs, 9 fonts, the original 10 languages plus Joseph's, theme-scoped chart colours | One theme pair (`joseph-terminal/apps/web/src/styles/tokens.css:18,98`) and one font. **Partly superseded 2026-12-22**: the locale layer now exists (`@joseph/i18n`, en + zh-TW at ~3,000 keys, top-bar picker; the zh-TW values awaiting human review), but the other nine OpenTern languages, the extra themes and fonts remain open. |
| 8 | Proposal line 320, the agent row (chat, three CLIs, accounts, history, attachments, usage, approvals) | **Superseded 2026-12-22**: the in-app chat now exists (Tier-1/Tier-2 panels, Claude Code/Codex/Hermes, Hermes ACP approvals). Accounts, persisted history, attachments and usage meters remain open. |
| 9 | Proposal line 333 and `crates/terminal-keymap/src/action.rs:8`: 73 actions | Pinned to 0.3.15. Upstream 0.3.16 has 76: XABCD, Elliott correction and Elliott triangle were added. The baseline's "21 actions await their features" is accurate. |
| 10 | `docs/migration/RUST_TERMINAL.md:74,77`: workspace tabs, and watchlist add with `Alt+W` / `Shift+Enter`, delivered | Only in the Rust/Leptos shell (`crates/terminal-app/src/workspace.rs:96`, `keys.rs:332`). The Next.js Terminal has one workspace (`apps/web/src/composition/runtime.ts:380`) and no add-from-search. |
| 11 | `docs/FEATURE_STATUS.md:12,13,16,17`: Chart core, Drawing, Strategies and alerts, and Paper all **Done** | These are Done against Joseph's own TradingView audit, not OpenTern parity: 5 of 15 chart types, no drawing templates or multi-select, a 6-metric report with no Lab, alerts on closed bars only, and brackets for perpetuals only. |
| 12 | `docs/FEATURE_STATUS.md:11`: licence and vulnerability scans **Done** | `.github/workflows/security.yml:72-93` audits npm and Python only. There is no `cargo deny` or `cargo audit`, although Rust services and the desktop app now ship. The proposal's Cargo SBOM release condition is not implemented. |
| 13 | `docs/scripting/STRATEGIES.md:125-127` and `docs/USER_MANUAL.md:196`: set initial equity, commission and slippage in the Strategy panel | The panel has no such fields (`features/strategy/strategy-store.ts:241-247`); only the Python editor does. |
| 14 | `docs/reports/TRADINGVIEW_GAPS_2026_11_26.md:11,33-34`: standalone price alerts unimplemented | Stale: seven built-in Alert scripts and an Alert manager exist. Its list of what is still open (frequencies, expiry, chart creation, drawing alerts) is still right. |
| 15 | Proposal line 131: remove `lightweight-charts-drawing` and its bridge | That bridge is the only source of about 13 OpenTern-parity tools today. Removing it before WP-B14 turns those rows MISSING. |
| 16 | `crates/terminal-desktop/tauri.conf.json:24`: "encrypted LAN handoff" | Encrypted, but not limited to the LAN: any internet address is accepted (`app.rs:355-360`). |

### A. Charts

- `docs/FEATURE_STATUS.md:12` marks Chart core **Done** ("chart types, scales ... compare ... templates"). The code has 5 of OpenTern's 15 chart types (`workspace.schema.json:196`), compare only on a % axis capped at 3 (`workspace.ts:84`), and no chart settings dialog. "Done" is measured against Joseph's own TradingView audit, not OpenTern parity. `OPENTERN_RUST_BASELINE.md:99` lists "chart styles beyond candles and Heikin-Ashi" as open, but only for the Rust shell.
- `docs/USER_MANUAL.md:259` says Alt PgDn/PgUp go to the "next/previous chart layout". The code cycles grid shapes (`shell-features.ts:169`, `workspace.ts:657`). In OpenTern the same keys open the next saved named layout (CHANGELOG 0.3.10 l.173), and the proposal's keyboard table (`OPENTERN_RUST_MIGRATION_PROPOSAL.md:343`) takes that behaviour as its target. Same keys, different meaning.
- `web/shell/layers-menu.tsx:120` labels the toggle "Session breaks (UTC)". On exchange calendars, `chart-pane.tsx:1028` draws the breaks in the exchange time zone, so the label is wrong there.
- `OPENTERN_RUST_BASELINE.md:100` says "21 actions await their features". This matches the code: 21 of 73 keymap actions are missing from `ACTION_COMMANDS` (`keymap.ts:425`). They are the 14 `workspace.*` actions, `chart.maximize.toggle`, `chart.scale.auto`, `app.fullscreen.toggle`, `alert.create`, and the eraser, measure and zoom tools. In the Settings shortcut list, Workspaces, maximize, auto scale and full screen all show as unavailable.
- `docs/migration/RUST_TERMINAL.md:74` lists workspace tabs (new, duplicate, close, reopen, rename, move, Alt 1…9) as delivered. That is true only for the Rust/Leptos shell (`crates/terminal-app/src/workspace.rs:96`). The Next.js Terminal that users run has one workspace (`runtime.ts:380`).
- `docs/USER_MANUAL.md:87` says Heikin Ashi is "display only, never used for signals". OpenTern runs studies on the transformed bars, as TradingView does. No maintainer decision covers this difference, so it is recorded as gap A-17.

### B. Drawings

- `docs/USER_MANUAL.md:118-128` lists the first-party tool set (circle, rotated rectangle, arc, curve, zone box…). The toolbar actually shows the 86 `reference.*` kinds plus `zone-box` and the two engine tools, and hides the first-party ones (`web/shell/drawing-toolbar.tsx:241-249`).
- `docs/USER_MANUAL.md:131` says the style bar sets "fill, extend". For the REF tools the toolbar offers, neither control appears: the REF canonical style has no `fill_color` or `extend_*` (`jt/drawing-tools/src/reference/index.ts:348-366`; `drawing-style-bar.tsx:121, 262-299`).
- `docs/FEATURE_STATUS.md:13` says "37 anchored tools". The UI registers 123 (37 + 86) and shows 89; the count and description are stale. FEATURE_STATUS marks Drawing "Done", but templates, multi-select, interval visibility, eraser/measure/zoom and the sizing/levels/text panels are absent (rows above).
- `docs/migration/DRAWINGS.md:72-74` says the volume profiles "draw only their range" until the engine ships `builtin:volume_profile`. That holds for the Rust core only. The Next.js Terminal renders full profiles in the browser through the REF bridge from bar volume (`reference/index.ts` `coordinates()`).
- `docs/migration/OPENTERN_RUST_MIGRATION_PROPOSAL.md:131` plans to remove `lightweight-charts-drawing` and the bridge. Today that bridge is the only source of about 13 OpenTern-parity tools (WP-B14). Removing it before the replacements exist turns those rows into MISSING.
- `docs/migration/OPENTERN_RUST_MIGRATION_PROPOSAL.md:310` lists "複製樣式" (copy style) as OpenTern scope. OpenTern has no copy-style feature; its equivalents are templates and the "use this style for new drawings" star (drawbar.rs:306-318, :996).
- `docs/migration/OPENTERN_RUST_MIGRATION_PROPOSAL.md:346` maps OpenTern's `Shift+drag` quick measure. Joseph uses Shift to constrain the angle (controller.ts:477), and the keymap's `drawing.tool.measure`/`eraser`/`zoom` actions have no command (keymap.ts:425-480). This matches the baseline's "21 actions await their features" (`OPENTERN_RUST_BASELINE.md:100`), but `docs/USER_MANUAL.md:126` still lists "measure" under the tools, where it is only the price/date range drawings.
- `docs/USER_MANUAL.md:132` ("saved per instrument") omits that storage is per workspace and per chart store. Two charts of one instrument do not sync, and the later autosave can overwrite the other (B-52).

### C. Scripting

| Doc | Claim | Code |
|---|---|---|
| `docs/scripting/STRATEGIES.md:125-127` | In the Strategy panel you "set initial equity, commission and slippage, and press **Backtest**" | Strategy panel has no such fields; `web/features/strategy/strategy-store.ts:241-247` sends only version, instrument, tf, limit, inputs, so runs use the server defaults 10,000 / 0 / 0 (`me/scripts/models.py:377-385`). Only the Python editor exposes them (`web/shell/python-editor.tsx:158-160,542-560`). Button is "Run backtest" (`strategy-panel.tsx:436`). |
| `docs/USER_MANUAL.md:196` | Strategy → Backtest runs "with initial equity, commission and slippage" | Same as above: fixed defaults, not user-set in that panel. |
| `docs/migration/OPENTERN_RUST_BASELINE.md:101` | "`joseph-indicators` implements the 102 baseline IDs…; an optional catalog exposes them as `builtin:rust-<id>`" | True for the crate, but the Terminal does not show them by default: flag defaults to `false` and the default image lacks the `rust` extra (`docs/OPERATIONS.md:151`; `me/platform/config.py:805`). `correlation` is never exposed (`rust_indicators.py:395-405,460-464`). |
| `docs/migration/OPENTERN_RUST_MIGRATION_PROPOSAL.md:315` | Indicators row: deliver the 102 built-ins "with defaults, parameters, line styles, levels, styles and templates" | Settings dialog edits inputs and one colour per plot only (`indicator-settings-dialog.tsx:348-380`); no line style/level/fill editing, no indicator templates. Plan, not a "done" claim, but the baseline lists phase 4 as "Engineering largely done" without these UI items in its "Open" list. |
| `docs/FEATURE_STATUS.md:16` | "Strategies and alerts: **Done**" (backtests with orders, trades, equity and metrics) | Report has 6 metrics (`strategy-panel.tsx:457-466`); none of the proposal's Strategy Report acceptance items (`OPENTERN_RUST_MIGRATION_PROPOSAL.md:316`: 6 tabs, CSV, pyramiding, margin, order lifecycle) exist, and the Lab (l.317) has no code at all. |
| `docs/FEATURE_STATUS.md:15`, `README.md:105` | "nine built-in indicators" | Accurate for the default Terminal, but understates the engine: 102 Rust built-ins exist behind a flag; the two docs and the baseline disagree on what users get. |
| `docs/scripting/INDICATORS.md:244-247` | Rust EMA seeds with SMA; `builtin:ema` seeds with first close | Correct, but means the default-visible EMA differs from TradingView/OpenTern values (C-36). |

### D. Market data

- docs/FEATURE_STATUS.md:14 says "No crypto order-book streams". The code has live L2 books: crates/market-feeds/src/{binance,bybit,okx,coinbase,kraken,bitget,mexc,lighter}_book.rs, hyperliquid.rs, and joseph-market-engine/.../adapters/depth/*.py. OPENTERN_RUST_BASELINE.md:100 also says "order books for nine venues … in both Market services".
- docs/FEATURE_STATUS.md:14 lists "XTAI/XNYS/USBOND calendars" but not XNSE (crates/market-core/src/calendar.rs:86). The same line says Alpaca is "not yet live with a key", while OPENTERN_RUST_BASELINE.md:99 records an Alpaca live smoke that passed on 2026-12-06.
- docs/migration/OPENTERN_RUST_BASELINE.md:98 says the live smoke read "Binance, Bybit and OKX spot and perpetuals". The candle feeds exist, but Binance spot (listings/binance.rs:1-3 perps only; adapters/binance.py:52 fapi only) and OKX swaps (listings/okx.rs:37 spot only; okx.py:168) are in neither catalog. Users cannot find them in search, and the Python Market routes Binance spot only for BTCUSDT (rust_binance.py:50-60).
- docs/migration/OPENTERN_RUST_MIGRATION_PROPOSAL.md:216 (first batch, "永續另有 funding" = "perpetuals also carry funding"): Bybit funding is not read (bybit.py has no `fetch_funding`, so base.py:694 raises Unsupported; bybit_ticker.rs:120 `funding: None`), and OKX has no perpetual listing at all.
- docs/MARKET_DATA_SCOPE.md:18 says "Binance and Bybit use WebSocket candles, the other three use explicit REST polling". That is true only of the Python Market. The Rust Market streams OKX over its business WebSocket (crates/market-feeds/src/okx.rs:1-6) and Kraken over WebSocket v2 (kraken.rs:1).
- docs/USER_MANUAL.md:86 and the instrument-selector.tsx:7-8 header list the tabs as All, Crypto, Taiwan stocks, US stocks, Bonds & rates. The code also has "FX, commodities & RWA" (shell/markets.ts:31-38).
- docs/MARKET_DATA_SCOPE.md:23 offers NSE charts (Rust Market), but the Terminal picker has no India group: `marketGroupOf` (markets.ts:87-97) sends XNSE instruments to "Crypto", and GROUP_VENUES (markets.ts:53) omits `nse`, even though VENUE_BADGES has `nse` (instrument-selector.tsx:79).
- crates/market-engine/src/api/calendars.rs:9-10 notes that the Python service answers 404 for XNSE. So with the Python Market serving the Terminal, NSE sessions (and the market-status badge for NSE) are unavailable. MARKET_DATA_SCOPE.md does not state this for calendars.

### E. Market analysis

| Doc | Claim | Code | Note |
|---|---|---|---|
| docs/scripting/INDICATORS.md:249-251; OPENTERN_RUST_BASELINE.md:101 ("102 baseline IDs") | Rust built-ins, Seasonality among them, can be listed and used as `builtin:rust-<id>` | joseph-market-engine/src/joseph/scripts/builtin/rust_indicators.py:276-278 keeps `row[:10]` of every table row; Seasonality has 14 columns (Date, 12 months, Year: crates/indicators/src/families/charted.rs:47,633-634) | Sep, Oct, Nov, Dec and Year never show. Also `JOSEPH_SCRIPT_RUST_BUILTINS` is off by default (docs/OPERATIONS.md:151) |
| docs/USER_MANUAL.md:44-49 | "click a tile to open its chart" | heatmap_nifty.py:76-78 marks every NIFTY 500 tile chart-unavailable and gives it no `instrument_id` | docs/HEATMAPS.md:66 mentions "No chart" only in general terms; the NIFTY 500 case isn't called out |
| OPENTERN_RUST_MIGRATION_PROPOSAL.md:376 | Overview keeps the last known board and says it's stale; same source and price basis as watchlist/chart | heatmap-view.tsx:860-905 shows as-of time but no age warning; watchlist-panel.tsx:200-216 polls `/v1/market/snapshot` per symbol every 5 s, apart from the heatmap | The plan isn't met yet (E-14, E-20) |
| docs/migration/RUST_TERMINAL.md:77 | Watchlist "add with `Alt+W` or `Shift+Enter` in search" | True only in the Rust shell (crates/terminal-app/src/keys.rs:332); the Next.js search has no Shift+Enter or star | Users don't see the Rust shell yet |
| OPENTERN_RUST_MIGRATION_PROPOSAL.md:311 | Right-hand widgets keep the layout: watchlist groups, flags, pre/post-market; Hotlists, Notifications, News, Calendar/earnings | None of these exist in Next.js (E-61–E-69, E-73, E-77–E-96); RUST_TERMINAL.md:77 lists them as missing in the Rust shell too | Consistent with "Partial" there. Nothing in FEATURE_STATUS.md claims them |
| heatmap-view.tsx:243-254 vs OpenTern 0.2.7 fix | Group header shows the sector's change | Average weighted by today's size | Different from OpenTern's total-cap method; over 1M–1Y it can overstate winners (E-08) |

### F. Trading and alerts

- `docs/reports/TRADINGVIEW_GAPS_2026_11_26.md:11,33-34` says standalone price, drawing and indicator alerts "remain unimplemented". The code now has seven built-in Alert scripts and an Alert manager (`ME/scripts/builtin/alerts/*.py`, `JT/features/alerts/alert-manager.tsx`), so the report is stale for price-crossing and percent-change alerts. Its "Next" list is still accurate: once/bar-close frequency, expiration, chart and context-menu creation, and drawing alerts are all still missing (F-53, F-61..F-65, F-71..F-75).
- `docs/FEATURE_STATUS.md:17` marks "Paper and shadow trading" **Done** including "brackets". Brackets work for perpetuals only; stocks and ETFs have "no attached SL/TP" (`docs/USER_MANUAL.md:213`; `JT/features/trading/order-ticket.tsx:12`). The paper simulator advertises every order type (`EX/adapters/paper.py:63`, `_ALL_TYPES`), including `stop_limit`, but the ticket offers only Market, Limit and Stop (`order-ticket.tsx:110-114`). `USER_MANUAL.md:207` matches the code here, but no doc says stop-limit is unreachable from the UI.
- `docs/migration/OPENTERN_RUST_BASELINE.md:100,102` says both Market services serve order books for nine venues. That is true for the backend, but no Terminal feature consumes `getOrderBook` or the `orderbook` stream; only `mock-provider` and the test fakes do (`joseph-terminal/apps/web/src/features/trading/testing/fake-context.tsx:157`). The proposal row `OPENTERN_RUST_MIGRATION_PROPOSAL.md:318` (ladder, cumulative, trades, out-of-sync, reconnect, ladder orders) is entirely open in the UI.
- `docs/USER_MANUAL.md:192` lists Notifications as Telegram, LINE, e-mail or webhook. The code also offers WhatsApp and Browser/mobile push (`notifications-panel.tsx:39-50`; `ME/alerts/domain/model.py:23-33`), so the doc under-claims.
- `docs/FEATURE_STATUS.md:16` ("Strategies and alerts", **Done**) describes alert jobs "on newly closed bars". This matches the code (`ME/scripts/jobs.py:949-958`, a 10 s poll). Taken as parity with OpenTern, though, "Done" hides that Joseph has no live or intrabar triggering, frequency options or expiry.
- The proposal's paper row (`OPENTERN_RUST_MIGRATION_PROPOSAL.md:318`: several paper accounts, trailing, bracket, ladder ordering, persistence) is a migration *scope* statement, not a claim that it is done. In code, multiple user accounts, trailing stops and ladder ordering are all absent (F-01, F-17, F-42).
- The keymap `alert.create` (Alt+A) is defined in the Rust keymap (`crates/terminal-keymap/src/action.rs:664-670`). The Terminal shows it as "Unavailable" (`JT/shell/keyboard-shortcuts.test.tsx:111`), which matches the baseline's "21 actions await their features".

### G. Agent and settings

1. **Keyboard action count is pinned to an older OpenTern.** `docs/migration/OPENTERN_RUST_MIGRATION_PROPOSAL.md:333` ("73 個 action，33 個視圖/工作區操作和 40 個工具") and `crates/terminal-keymap/src/action.rs:8` follow v0.3.15. Upstream 0.3.16 added XABCD, Elliott correction and Elliott triangle (`chart/draw.rs:173` `Tool::ALL` is 44; `keys.rs:100-107` gives 76 actions; their shortcuts are `""`, i.e. unbound). The contract `packages/contracts/keymap/default-keymap.json` still has 73.
2. **"21 actions await their features"** (`docs/migration/OPENTERN_RUST_BASELINE.md:100`) is accurate. These 21 are missing from `TS/keymap.ts:425-478` `ACTION_COMMANDS`: `alert.create`, `app.fullscreen.toggle`, `chart.scale.auto`, `workspace.next/previous/new/close/reopen`, `workspace.switch.1`…`9`, `chart.maximize.toggle`, `drawing.tool.eraser/measure/zoom`. Fourteen of them (the workspace ones) already work in the Rust shell (`crates/terminal-app/src/keys.rs:135-145`), but the user-facing Next.js Terminal does not have them.
3. **Alt+digit clash.** `docs/USER_MANUAL.md:263` documents `Alt 1/2/4/8` as fixed layout keys (`TS/keymap.ts:494-497`). The keymap contract gives `Alt 1`…`Alt 9` to `workspace.switch.N`. When workspaces are wired, the keymap layer wins over fixed keys (`feature-registry/src/registries.ts:287-295`), and the layout keys would stop working without warning. The manual and code need a decision.
4. **Measure vs price range.** `docs/USER_MANUAL.md:255` lists "Alt ⇧ Q: Measure (price range)". Upstream, Measure is `Alt Shift M` (unavailable in Joseph) and `Alt Shift Q` is the Price range tool (`chart/draw.rs:241,253`).
5. **Agent bridge environment** — corrected on re-check: the "cleared environment" claim is stale. The bridge was fixed on 2026-12-07 (`1ce55797`): an allowlist over `env_clear()` now passes `HTTP(S)_PROXY`/CA bundles, `CLAUDE_CONFIG_DIR` + the Bedrock/Vertex/Foundry/API-key/long-lived-token sign-ins and `CODEX_HOME`/`OPENAI_API_KEY` (`agent/bridge.rs`; `DESKTOP.md#local-agent-bridge`); `JOSEPH_*`/`HERMES_*` still never pass, and the chat session runtime re-filters every turn through the same policy (`27341b42`). What remains true: no in-app multi-account discovery/picker (G-07), no sign-in status check (G-08), no local one-time-token proxy relay (G-34 — env pass-through is not OpenTern's relay).
6. **Agent row in the proposal** (`OPENTERN_RUST_MIGRATION_PROPOSAL.md:320`, `:348`) describes the target (chat, three CLIs, accounts, history, attachments, usage, stop, 1/2/3 approvals). **Superseded by the 2026-12-22 second wave**: the in-app chat now exists — Tier-1 status and Tier-2 conversation panels in the Terminal over a session runtime hosting Claude Code, Codex and Hermes (profile-selectable), with the Hermes ACP approval surface (cards, fail-closed decisions, rail badge) and user-triggered stop and queueing. Still open from the row: persisted chat history (G-12), attachments (G-14/G-15), usage meters (G-21/G-23), account discovery (G-07) and the ~40 in-app agent tools; C4 (targeted ops in chat) is deferred pending trading-domain input, and the agent stays not trade-capable by default.
7. **Languages.** The proposal (`:321`) says "原有 10 語系配合 Joseph 語系", and phase 6 (`:547`) expects desktop and browser to match "同 viewport、語系、字型". **Partly superseded by the 2026-12-22 i18n program**: `@joseph/i18n` (i18next, English source text as the key) ships with en and zh-TW catalogs at ~3,000 keys, a top-bar locale picker and parity audit tests; the zh-TW values are machine-translation drafts awaiting human review (safety-critical keys first). Still open: the other nine OpenTern locales (G-85 to G-93) and desktop/browser locale parity.
8. **Themes and fonts.** The proposal (`:321`) promises "六對 12 主題…9 字型…主題專屬圖表色". The code has one pair (`tokens.css:18,98`), one font (`tokens.css:55`) and no user chart colours. The baseline does not record these as open.
9. **MCP tool count.** The study-date figure is superseded: the baseline's "71 Python MCP tools" (a count of `/v1` operations in `crates/market-mcp/contracts/{market,execution}-openapi.json`, excluding `/v1/mcp/connections`) is now **117** — 91 market + 26 execution, the market side having gained `market_get_fundamentals` with the fundamentals board (`9b01240d`; `crates/market-mcp/fixtures/python-tools.json`; see `docs/MCP_CAPABILITIES.md` and `docs/migration/RUST_MCP.md`). They are generic REST wrappers. There is no watchlist, workspace, seasonality, custom-index or Strategy Lab tool (G-46, G-52, G-55, G-61, G-63).

### H. Platform

| Doc claim | Code evidence | Verdict |
|---|---|---|
| docs/migration/DESKTOP.md:212-213 "Checking contacts the feed only when the user clicks Check now or turned on automatic checks"; the panel offers "Check for updates when Joseph starts" (desktop-ui/index.html:42) | `check_automatically` is only stored (settings.rs:33,47) and written (app.rs:392); nothing calls `update_check` at startup (grep in crates/terminal-desktop and desktop-ui/panel.js) | The automatic check is advertised but never runs |
| docs/migration/OPENTERN_RUST_BASELINE.md:103 "The Terminal uses the desktop commands through `__JOSEPH_DESKTOP__`" | joseph-terminal/apps/web/src does not call `handoff_offer` or `handoff_receive`; `session_token_set`/`clear` have no UI caller (DESKTOP.md:306-307 admits it); only workspace import and export are used | Overstated: only the file dialogs and `desktop_info` are used |
| OPENTERN_RUST_BASELINE.md:103 "Desktop acceptance: Engineering largely done" and proposal 實作進度 階段 6 | OpenTern desktop capabilities absent: nearby devices, autostart, `--demo`, `--licenses`, What's new, backups, one-line installers, ARM64 and universal builds, per-user Windows installer (rows H-32 to H-77) | "Largely done" holds only for the shell features Joseph chose; it does not hold against the OpenTern desktop baseline that the proposal table "外觀、設定、可攜與更新" sets |
| Proposal table "外觀、設定、可攜與更新" promises "Linux/macOS/Windows 封裝、校驗" and "離線 DEMO、What's New" | No SHA256SUMS or checksum-verifying installer (H-62); DEMO only at build time (H-57); no What's new (H-53) | Planned but not delivered; the baseline does not list these as Open |
| docs/FEATURE_STATUS.md:11 Foundation **Done**: "secret, licence and vulnerability scans" | security.yml:72-93 audits npm and Python only; no deny.toml or cargo audit, although Rust services and the desktop now ship | Stale for the Rust workspace |
| Proposal 發布通過條件 and MIT 發布條件 3: SBOM and content audit of Cargo, Python and npm dependencies; perf baseline incl. pan/zoom p95 and 8-pane frame latency | Only Docker BuildKit SBOM for images (ci-cd.yml:368); tools/rehearsal/tolerances.json covers services only; no client frame benchmarks (H-112) | Release conditions not implemented for the Cargo SBOM or client performance |
| docs/migration/DESKTOP.md:221-223 lists update targets "`linux-x86_64-appimage`, `macos-aarch64-dmg`, `windows-x86_64-msi`, ..." | The publish job writes only these three targets (desktop.yml:295) | The "..." suggests more targets than exist; there are no ARM64 Linux/Windows or Intel macOS targets |
| crates/terminal-desktop/tauri.conf.json:24 longDescription "encrypted LAN handoff" | Encryption holds (handoff.rs:1-28), but the receiver accepts any internet address (app.rs:355-360) and the sender binds 0.0.0.0 | "LAN" is not enforced (H-30) |
