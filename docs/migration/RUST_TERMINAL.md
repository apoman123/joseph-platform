# The Rust Terminal shell

> **Which terminal does this describe?** This document tracks
> `crates/terminal-app`, the experimental Rust/Wasm shell served behind a
> flag — **not** the product Terminal (`joseph-terminal`, the Next.js app
> users run). Product Terminal features land there first: the nine new
> chart styles, the news and sentiment widget, the order-flow depth ladder,
> walk-forward in the Strategy Lab, the watchlist flags and Rust-script
> editor support (2026-12-21/22), and then the agent-chat panels, the
> i18n program and the fundamentals board (2026-12-22 second wave — see
> [FEATURE_STATUS.md](../FEATURE_STATUS.md)); none of those touched this
> shell. An "Open" row in the table
> below is the shell's gap, not the product Terminal's.

`crates/terminal-app` is the first Rust/Wasm Terminal. It is a Leptos
client-side app that the Rust market server serves behind a flag. The
Next.js Terminal is unchanged and stays the default. This is the stage 3
step "逐步替換 Next 主路徑" of the
[migration proposal](OPENTERN_RUST_MIGRATION_PROPOSAL.md#實作順序與交付): the shell
and chart exist in Rust, but they do not yet replace any Next.js route.

The app composes the existing crates:

| Crate | Used for |
| --- | --- |
| `joseph-chart-core` | Candle and Heikin-Ashi geometry. `transform` smooths the whole loaded history once, and `layout` places the visible slice. |
| `joseph-drawing-core` | The 40 tools, placement, hit-testing, handles, `Document` commands with undo/redo, and the chart transform (`Viewport`) |
| `joseph-indicators` | The built-in registry, searched in the Indicators dialog and computed with `run_batch` |
| `joseph-terminal-keymap` | Chords, focus contexts and `Keymap::resolve`. The Web keymap replaces browser-reserved defaults with `web_alternative()`. A test checks it against `joseph-terminal/packages/contracts/keymap/default-keymap.json`. |
| `joseph-terminal-web` | `treemap_layout` for the market overview's sectors and tiles |

The browser uses only Market's versioned API: `GET /v1/candles` for
history and paging, `/v1/stream/market` for live candles,
`/v1/instruments` for symbol search, `/v1/market/snapshot` for the
watchlist, and `/spike/overview` for the overview boards. The crate
depends on no feed, engine, HTTP-server or HTTP-client crate. The Rust CI
dependency-boundary check covers it.

## Run it

Use Rust 1.94 or later with the `wasm32-unknown-unknown` target and the
wasm-bindgen CLI 0.2.108, as for
[the migration slice](RUST_WORKSPACE.md#run-locally).

```sh
tools/build-terminal-app.sh                 # writes target/terminal-app
JOSEPH_RUST_TERMINAL_DIR=target/terminal-app \
  cargo run --locked -p joseph-market-engine
```

Open <http://127.0.0.1:8040/terminal/>. With the default `fixture` source,
the chart shows synthetic Binance spot and perpetual series. Use
`JOSEPH_RUST_SOURCE=live` for public venue data. `WASM_BINDGEN=<path>`
selects another wasm-bindgen binary. The market-engine Docker image builds
the app into `/terminal-app` and sets the flag.

The server serves only `index.html`, `app.css`, `terminal_app.js` and
`terminal_app_bg.wasm` from that directory. Without the flag, `/terminal/`
answers with the usual v1 not-found envelope.

### Tests

- `cargo test -p joseph-terminal-app` runs the state and geometry tests
  natively. They cover workspace tabs, the chart viewport and frame, bar
  merging, stream parsing, drawing interactions, keymap dispatch, studies,
  the watchlist and the overview layout. The browser adapter (`src/ui`) is
  compiled only for `wasm32`.
- `crates/market-engine/tests/rust_terminal.rs` checks the static route and
  its allowlist.
- `joseph-terminal/apps/web/e2e-rust/terminal.spec.ts` drives the app on
  the fixture server. It runs with the other `playwright.rust.config.ts`
  specs. It covers chart paint at the device pixel ratio, drag and wheel,
  history paging, interval, style and workspace switches, a trend line
  with undo, redo and delete, EMA and RSI from the registry, and `Alt+M`
  with a sector zoom and a tile that opens its chart.

## What is implemented

Status against the proposal's
[interface table](OPENTERN_RUST_MIGRATION_PROPOSAL.md#opentern-介面與功能對照).
"Done" means implemented with tests in this shell. "Partial" means part of
the row works. "Open" means the row has not started.

| Row | Status | What exists | Open |
| --- | --- | --- | --- |
| 工作區、版面與頂欄 | Partial | Workspace tabs: new, duplicate (reducer), close, reopen, rename (double-click), move (reducer), next/previous, `Alt+1…9`. Only the active workspace's chart is loaded. Top bar: symbol search, quick intervals and the full interval list, chart style, indicators, undo/redo, overview toggle. | Layouts with up to eight charts, splitters and sync, maximize, named layouts, alerts, replay, export, narrow-window collapse, saving workspaces |
| 價格圖、軸與重播 | Partial | Candles and Heikin Ashi from chart-core. Any served interval. Auto price scale, UTC time scale, crosshair with value and time tags, last-price line. Pan by drag, wheel, Shift+wheel or arrows. Zoom on the pointer. History paging through `/v1/candles?to_ms=`. Live `candle.updated` with confirmed or newer revisions winning, `snapshot_required` reloading history, and resume by `last_sequence`. DPR-correct canvas. | The other 13 chart styles, log, percent and locked scales (`Alt+L/P/U` report "not in this build"), price-axis drag, compare, calendar jump, replay, saved viewports, templates, screenshots |
| 繪圖與交易規劃 | Partial | All 40 tools from the drawing-core registry in an 8-group toolbar with their shortcuts. Click, drag, multi-click (double-click ends), freehand and pointer-mode placement. Select, move handles and bodies (one undo step per gesture), eraser, measure and zoom boxes, Delete, undo/redo, hide drawings, object tree. Drawings are kept per instrument in memory. | Magnet UI, exact coordinate entry, in-shape text editing, group select (the core has `select_in_rect`), lock and hide per object, style editing, persistence through `DrawingCollection`, study inputs for AVWAP, volume profile and regression |
| 右側 widgets | Partial | Right rail with Watchlist (Market snapshot price and 24h change, add with `Alt+W` or `Shift+Enter` in search, remove) and Object Tree | Groups, sorting, flags, pre/post-market, hotlists, notifications, news, calendar, data window, order flow, agent |
| 市場總覽與三類熱圖 | Partial | `Alt+M` and the top-bar button. The overview replaces the chart and bottom panel and keeps the right side. It has market and period pickers, a squarified sector treemap with headers, sector zoom with Esc back, overflow sectors as buttons, a color legend, and crypto tiles that open their Binance chart. | Universe and colour-scale options, custom-index and optimization heatmaps, tooltips matching the reference |
| Screener | Open | | |
| Indices 與 Seasonality | Open | | |
| 指標與 Script Editor | Partial | Searchable list of every chartable built-in (`/` or the button). Overlays share the price pane. Pane studies get their own pane, scale and levels. Line, histogram (per-bar colors) and dot plots, plot offsets, legend with remove. | Inputs and styles, templates, shape and background plots, study drawings, seasonality-type charts, secondary symbols, Script Editor |
| Strategy Report | Open | | |
| Strategy Lab | Open | | |
| Paper Trading 與 Order Flow | Open | | |
| 告警與提醒 | Open | | |
| Agent 與 MCP | Open | | |
| 外觀、設定、可攜與更新 | Partial | Joseph's dark tokens with the light palette under `prefers-color-scheme`. The chart reads its colors from CSS variables. A shortcuts list shows the Web chords in effect. | Theme picker, fonts, languages, settings, shortcut recording, import/export, desktop packaging |

### Keyboard

Every key goes through `Keymap::resolve` with the focus context of the
focused element:

- Text fields are `TextInput`.
- The symbol dialog is `SymbolSearch` and the other dialogs are `Dialog`.
- The canvas is `Chart` and the overview is `Overview`.
- Anything else is `Workspace`. IME composition is `ImeComposition`.

On the chart, typing opens symbol search, digits open the interval prompt,
`/` opens indicators, the arrows pan, Esc cancels and Delete removes the
selection. All 76 actions resolve to a command (the three 0.3.16 tools,
XABCD and the Elliott correction and triangle, show "not in this build
yet" here; the Web Terminal draws them). The ones without a feature
here (alerts, snapshots, full screen, scales, layouts, chart moves) show
"not in this build yet". Ctrl+T, Ctrl+W, Ctrl+Tab and Ctrl+Shift+T use the
contract's Web alternatives, such as Ctrl+Alt+N for a new workspace.

## Visual parity

The layout follows the reference shell's structure: a workspace row and a
top bar as one band, a left drawing bar, cards with 9 px corners and a 5 px
gap, a right rail with a sliding widget card, and a bottom tab strip. The
overview takes the chart and bottom-panel area. Colors, type and icons are
Joseph's own. No OpenTern assets, icons or brand are used. Pixel parity has
not been measured. The proposal's per-panel screenshot comparison against
the pinned reference, at the same fixture, DPR, viewport and locale, is
still open. The canvas renders at the device pixel ratio, and the e2e spec
checks the backing-store size.
