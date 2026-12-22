# Joseph Terminal user manual

How to use Joseph Terminal, the platform's browser app, to chart, draw, screen, run strategies, backtest and trade. Operators start with the [operations runbook](OPERATIONS.md).

## Orientation

The terminal charts crypto perpetuals and spot (Binance, Bybit, OKX, Coinbase, Kraken, Deriv, Bitget, Hyperliquid, Lighter, MEXC), FX, commodities and tokenized assets, Taiwan stocks and ETFs (TWSE, TPEx), US stocks and ETFs (Nasdaq, NYSE, Cboe BZX), India stocks (NSE) and US Treasury yields; futures and options are not offered. Indicators, screening, signals and backtests come from the market engine; orders pass the execution engine's risk gateway.

| Mode | When | What you see |
|---|---|---|
| **DEMO** | Built without a market engine URL | Synthetic `mock` instruments and a simulated paper broker; a hatched *Demo data* ribbon and *Demo mode* in the status bar. Nothing reaches a venue. |
| **Connected** | Built with the engine URLs | Real data. A failing feed shows *Stale* or *Unavailable*, never invented prices. Without an execution engine, trading says *Trading is not connected*. |

DEMO instruments: `mock:perp:BTCUSD`, `ETHUSD`, `SOLUSD`; `mock:stock:ACME` (NYSE); `mock:etf:TLTD` (US bond ETF); `mock:stock:9901` (TWSE); `mock:etf:00999B` (TPEx bond ETF); `mock:rate:UST10Y`.

### Screen layout

| Area | Contents |
|---|---|
| Workspace row | One tab per workspace, *+* for a new one (see [Workspaces](#workspaces)) |
| Top bar | Instrument, timeframes, style, scale, *Indicators*, *Layout*, compare, templates, replay, screenshot, data badge, order mode, theme, language, ⌘K |
| Left toolbar | Pointer, eraser, drawing tools, measure, zoom, undo/redo, magnet, stay in drawing mode, lock all, hide all, remove drawings |
| Centre | 1, 2, 4 or 8 charts |
| Side panel | Market, Watchlist, Order flow, News, Agent, Screener, Strategy, Multi backtest, Objects, Order ticket |
| Bottom panel | Positions, Orders, Executions, Order history, Alerts, Notifications, Strategy Report, Multi Report, Audit, Risk controls, Accounts, Data health |
| Status bar | Venue feed health, UTC clock, chart attribution, licences |

Pane headers show instrument, timeframe, bar-close countdown, market status, link group (*Link A–D*: linked charts follow each other), feed menu (*Auto feed*, *WebSocket*, *REST polling*), OHLC and data badge. Panels collapse; drag edges and chart gaps to resize.

### Language

The top bar's language button picks the interface language: *System first*
(follow the browser's language list) or a fixed locale. The preference is
saved in this browser and survives reloads; number, date and chart-axis
formatting follow the active locale, and pinning English keeps the
historic English formatting byte for byte.

Two locales ship resources today: **English** and **Traditional Chinese
(繁體中文)**; the registry plans more (German, Spanish, French, Brazilian
Portuguese, Swedish, Russian, Hindi, Japanese, Simplified Chinese) without
shipping them yet. The English source text is the key every translation
hangs off, so English is always the canonical copy. The zh-TW copy is a
**machine-translation draft awaiting human review** — order refusals, risk
warnings and kill-switch confirmations in particular — so prefer English
when a zh-TW string reads wrong. Brand names, venue and instrument data
stay verbatim in every locale, and key codes (*Alt B*) are identifiers,
never translated; the shortcut action labels do translate.

### Chart tabs

The tab strip above the charts keeps one saved chart per market tab. Click
**+** to add a tab, then choose its market with the top-bar instrument picker.
Each tab retains its own symbol, timeframe, chart style, indicators and viewport.
Use the close button to remove a tab; the final tab stays open. Arrow keys,
Home and End select tabs, and Delete closes the focused tab.

There is no fixed saved-tab count. Tabs scroll horizontally and restore after
reload, subject to browser storage and memory capacity. Single-chart mode mounts
only the selected tab. Split layouts show a page of up to eight saved charts
containing the active tab, so inactive pages do not keep chart subscriptions open.

### Symbol search

The top-bar instrument picker searches every connected venue. Type a ticker
(`btc`), a coin's name (`bitcoin`), a company (`apple`) or words in any order
(`usdt eth`, `apple nasdaq`); spaces, punctuation, accents and a typo or two
do not matter. `BINANCE:` alone lists that exchange's biggest coins first,
and `binance:eth` searches only Binance. Your recent picks and the symbols of
the open watchlist come first, and the matched text is highlighted. Each row
shows its last price and today's change.

↑ and ↓ move through the results, Enter opens the highlighted one and Esc
closes the search. The star (or Shift+Enter) adds a result to the open
watchlist, or removes it, without leaving the search. With an empty box the
search lists your recent picks. Typing a letter anywhere on the chart opens
the search with that letter.

### Heatmaps

Choose **+** → **Heatmap** for a market map instead of a chart. Pick the data
set in the toolbar (stocks of an index or market, ETFs, or crypto coins), then
*Size by*, *Color by* and *Group by*. Click a sector header to zoom in and the
breadcrumb to go back; click a legend segment to hide those tiles; click a
tile to open its chart, or right-click it to add it to the watchlist. The
cogwheel sets the tile title, logo badge, shown value and colour scheme; the
camera saves or copies a PNG or a link to the view. Options the data sources
cannot supply are disabled with the reason. Details:
[Heatmaps](HEATMAPS.md).

### Indicator library

Click **Indicators** to open the searchable picker:

- **Built-ins** lists the engine's built-in indicators.
- **Plugins** lists indicators from plugin packages the operator installed.
- **My scripts** lists your own Python, Pine and Rust indicator, strategy and alert
  scripts, with a language filter. *Import* (or dropping files on the picker) saves
  `.py` and `.pine` files as your own scripts — Rust scripts are authored in the
  editor; see [Script editor](#script-editor).
- **My collection** lists indicators saved with the star button. The collection
  is saved with the workspace and shared by its chart tabs.

Built-ins and Plugins are listed by section: *Moving averages*, *Bands and
channels*, *Trend*, *Oscillators*, *Volatility* and *Volume*, then any other
section. Search matches every word you type against names, short names, ids,
categories and descriptions (for example *super* finds *Supertrend*); the
*Category* list narrows the list to one section. Long names are cut with
"…" and shown whole on hover. **Add** puts a study on the
current chart (add one more than once to compare settings). Escape or the
close button dismisses the picker and returns focus to the toolbar. Chart
options list the chart's studies with show/hide and settings, plus Volume,
Session breaks and Data window. Session breaks mark UTC days on 24x7 markets
and each trading session in exchange time on stock exchanges; the toggle
names the zone.

### Data badges

| Badge (ribbon) | Meaning |
|---|---|
| *Live* (solid green) | Native venue stream |
| *Polled* (dashed amber) | REST fallback: fine for charts, not for order flow or automation |
| *Replay* (dotted violet) | Historical replay; no orders from this chart |
| *Stale for 42s* (red) | No fresh data; new exposure is blocked |
| *Demo data* (hatched) | Synthetic, not a real market |
| *Unavailable* (red dashes) | Venue unreachable or not enabled; the chart stays empty |

Magenta marks are yours (drawings, draft orders); green and red show direction.

## Charts

- **Instrument:** click the symbol. Tabs: *All*, *Crypto*, *FX, commodities & RWA*, *Taiwan stocks*, *US stocks*, *India stocks* (NSE, served by the Rust Market with Yahoo's delayed data), *Bonds & rates*. Search by symbol (`BTC`, `2330`) or name (`台積電`). Each result is one venue's contract: `binance:perp:BTCUSDT` and `hyperliquid:perp:BTC` differ. *Delayed 15 min*: the deployment gets delayed data. *No API key*: the data source (Alpaca for US stocks) is not configured, so charts stay empty.
- **Style and scale:** fifteen styles — candles, hollow candles, bars, columns, line, line with markers, step line, area, baseline, high-low, Heikin Ashi, Renko, kagi, line break and point & figure (all display only, never used for signals); linear, logarithmic, percent, indexed to 100. Hover over the price scale and scroll to zoom prices vertically. Renko, kagi, line break and point & figure draw a series transformed from the raw bars, and that transformed series is a rendering only — studies, scripts and orders always see the raw bars, and bar replay shows raw bars until it ends. The styles with a transform or a level take a field beside the style menu; see [Chart styles and transforms](#chart-styles-and-transforms). See [Price scale](#price-scale).
- **Compare** up to 3 instruments on their own percentage axis, or merge them into the main scale.
- **Bar replay:** click *Bar replay*, then a bar (or *Start 100 bars back*); step or play at 1–10 bars/s. Later bars are hidden, studies show values up to the cursor bar and trading from that chart is off. *Back to live* ends it.
- **Screenshot:** PNG with instrument, venue, timeframe, data badge and UTC time.

### Chart styles and transforms

Most styles draw the raw bars. Four draw a series transformed from them — **Renko** (bricks), **kagi** (strokes), **line break** (lines) and **point & figure** (columns) — and **baseline** splits the close line at a level, its up and down bands taking the chart's colours. A transformed series is display only: studies, scripts and orders always see the raw bars, and bar replay shows raw bars until it ends. A field beside the style menu sets the active style and appears only while that style is selected:

| Style | Field | An empty field leaves |
|---|---|---|
| Renko | Brick size | Automatic — the nearest nice step of the mean true range of the newest bars |
| Baseline | Level (% of the pane, from the bottom) | 50 |
| Kagi | Reversal | Automatic — the ATR of the last 14 bars |
| Line break | Lines a reversal must break | 3 |
| Point & figure | Box size | Automatic — the ATR of the last 14 bars |
| Point & figure | Reversal (boxes) | 3 |

An empty field returns its setting to the automatic value or the factory default, the way the Renko brick-size field always did; the kagi and point & figure boxes and the Renko brick derive from recent movement, while the line-break count and the two reversal and level fields keep their factory value.

### Price scale

- **Toggles** at the bottom of the price scale: *auto* (fit the bars in view; dragging the scale turns it off, double-clicking turns it on), *log* and *%*. Percent and indexed-to-100 scales always fit the data.
- **Right-click the price scale** for its menu: *Auto*, *Lock price to bar ratio* (zooming time keeps the price span per bar), *Scale price chart only* (autoscale ignores indicators on the price pane), *Invert scale*, the modes (*Regular*, *Percent*, *Indexed to 100*, *Logarithmic*), *Move scale to left/right*, *Merge all scales into one* (compared symbols share the main scale in percent) and the labels: last price label and line, previous close, high and low in view, bid and ask (where the venue reports them; hidden in replay), countdown to bar close (under the last price label) and indicator values. *Scale settings…* opens [Chart settings](#chart-settings) on *Scales and lines*.
- Every toggle is saved with the chart and survives a reload. **Alt U** toggles auto; *Invert the price scale*, *Lock the price to bar ratio* and *Toggle the indexed-to-100 price scale* are in the command palette.

### Chart settings

Open with the gear in the top bar, *Settings…* in the chart's right-click menu, or ⌘K → *Chart settings*. Changes show at once; **OK** keeps them, **Cancel** (or Esc) restores what you opened with.

| Tab | Settings |
|---|---|
| Symbol | Candle body, border and wick (on/off, rising and falling colours); colour bars on the previous close; line and area colour and width; precision (default from the tick size, or 0–10 decimals); time zone; large numbers for the chart's market |
| Status line | Title, OHLC, bar change, volume, indicator titles, inputs and values |
| Scales and lines | Price scale behaviour and placement, the price-scale labels, vertical and horizontal grid, crosshair colour and style, symbol watermark, scale text and line colours and text size |
| Canvas | Solid or gradient background, top and bottom margins (% of the pane), right margin (bars) |
| Trading | Position and order lines on the chart; trading features add their own options here |
| Events | Session breaks, strategy execution marks |

- **Colours are kept per theme:** a colour set in the night theme leaves the daylight theme's colours alone, and switching back restores them. The ↺ next to a colour returns it to the theme's.
- **Template…** in the footer: *Save as my defaults* (new chart tabs open with them, per browser), *Apply my defaults*, *Reset to factory defaults*. **Apply to all charts** gives every chart of every workspace the same settings.
- **Chart templates** (top bar) save these settings with the style, scale, volume and indicators. Templates saved before chart settings existed still load and leave a chart's settings as they are.

### Time zone and large numbers

- **Time zone:** click the clock at the right of the status bar, or *Chart settings → Symbol → Time zone*: *Exchange* (exchange time for stocks and yields, UTC for crypto), *UTC*, *Local* (this browser's) or a city. The clock shows the active chart's zone; intraday time axes and the crosshair label follow it, while daily and longer bars keep their exchange date.
- **Large numbers** per market: thousands and millions, or lakhs and crores (India stocks default to lakhs and crores, grouped `1,23,45,678`). Set it in *Chart settings → Symbol*; it applies to the status line and data window volumes of every chart of that market.

### Chart menus and legend

- **Right-click the chart:** *Reset chart view* (fit the bars, auto scale on), *Copy price*, *Draw a horizontal line*, feature items (trade at price…), *Remove drawings* (unlocked drawings of the symbol, one undo step), *Remove indicators* (press twice to confirm), *Settings…*, *Open in new window*.
- **Legend** (indicators at the top left): ⌃ folds the rows, remembered per chart. Beyond six indicators the rest fold into *N more* (names on hover; click opens the object tree). Each row's ⋯ menu moves the indicator up or down or opens the object tree.
- **Object tree** (side panel, ⌘K → *Open the object tree*): the active chart's indicators (order, show or hide, settings, remove) above its drawings.
- **Pane heights:** drag the separators between the price, volume and indicator panes; the heights are saved per chart while the same panes show.

### Timeframes

| Group | Timeframes |
|---|---|
| Seconds | `1s` `5s` `15s` `30s` |
| Minutes | `1m` `3m` `5m` `10m` `15m` `30m` `45m` |
| Hours | `1h` `2h` `4h` `6h` `8h` `12h` |
| Days | `1d` `1w` `1M` (calendar month from the 1st, 00:00 UTC) |

★ pins a favourite. *Type a resolution*: a bare number is minutes (`15`), `S` seconds (`5S`), uppercase `M` months; unserved resolutions are refused, never approximated. Timeframes a venue lacks are dimmed with the reason; seconds marked *trades* are built from public trades, so their history is short (see [Delta](#delta)).

### Stock, ETF and yield sessions

| Market | Regular session |
|---|---|
| TWSE, TPEx | 09:00–13:30 Taipei; the closing auction is in the last bar |
| NYSE, Nasdaq, Cboe BZX | 09:30–16:00 New York (13:00 on early closes) |
| US Treasury yields | 08:00–17:00 New York, bond-market days |

- **Bars** start at the open and the last ends at the close; nights, weekends and holidays take no space. Times are exchange time (`ET`, `TPE`); crypto stays UTC.
- **Status badge:** *Open · closes 16:00 ET*, *Closed · opens Mon 09:30 ET*, *Holiday*, early-close notices.
- **Prices** follow the tick ladder (Taiwan stocks e.g. `48.55` below 50, `585` from 500; Taiwan ETFs 0.01 below 50, else 0.05; US 0.01). **Volume:** Taiwan in **張** (1,000 shares) in the data window and Market panel, shares on the volume pane.
- **US closes:** the free Alpaca IEX feed excludes the consolidated closing print.
- **Taiwan data:** official data gives coarse 1m bars, no seconds, and intraday history only since the engine started recording. With a Fugle free-tier key, per-symbol 1m history begins 2023-05-23 and live charts poll Fugle REST; official lists, bulk screening snapshots and MIS books stay separate. Official daily history is available for older dates.
- **Yields** are percent line charts without volume, Delta pane or ticket; trade a bond ETF.

## Drawing tools

| Group | Tools |
|---|---|
| Lines | Trendline, info line, ray, extended line, horizontal line and ray, vertical line, cross line, parallel channel, flat top/bottom, Andrews, Schiff and modified Schiff pitchforks |
| Shapes | Rectangle, zone box, polyline, ellipse, circle, triangle, rotated rectangle, arc, curve |
| Fibonacci, Gann | Fib retracement, extension, time zones, circles; Gann fan, Gann box |
| Patterns | XABCD, ABCD, head and shoulders, Elliott impulse, correction and triangle, triangle pattern |
| Positions, Measure | Long and short position (never places orders); price, date and date-and-price ranges |
| Engine studies | Anchored VWAP, regression channel; fixed-range and anchored volume profile |
| Annotations | Text note, callout, price label, arrow marks up and down, arrow, brush, highlighter |

- Click each point in order (drag for the brush); a polyline ends with a double-click or Esc. The **Objects** tab lists drawings and pattern ratios.
- A tool's shortcut arms the tool the toolbar shows, and its button lights up.
- **Pointer modes** (buttons under the pointer and above undo) draw nothing; press a button or its key again to return to the pointer:
  - *Eraser* (Alt ⇧ E): click drawings to delete them, one per click; it stays on until you press Esc. Locked drawings stay; *Undo* brings one back.
  - *Measure* (Alt ⇧ M): drag, or click twice, to see the change, its percent and ticks, the bars and time between the points and the volume traded. The next click clears it and returns to the pointer. Measures are never saved.
  - **Shift+drag** on an empty spot measures the same way with the pointer. Shift on a drawing still keeps its angle while you move it.
  - *Zoom in* (Alt ⇧ Z): drag a time range of two bars or more to show it, then the pointer returns.
- The **style bar** sets colour, width, line style, a second colour (fill, zones, down volume), *Extend*, *Stats* (change, %, bars, time, angle), *Price labels*, text, inputs, z-order, lock, hide and delete. Horizontal lines and rays have a price field (↑/↓ step a tick). *Magnet* snaps to OHLC (hold Alt to invert).
- **Several drawings:** Ctrl/⌘+click adds or removes a drawing; Ctrl/⌘+drag from an empty spot boxes drawings in (also Ctrl/⌘+click in the *Objects* list). Drag one of them to move them all; the bar then shows their count, one colour for all, lock and delete. Each of these is one undo step.
- **Drawing settings** (the gear) has tabs instead of raw JSON: *Style* (levels of Fibonacci and pitchfork tools: on/off, value, colour, remove, add, reset), *Text* (text, colour, size, bold, italic, left/middle/right and above/on/below), *Position* (entry, take profit and stop loss with ↑/↓ steps, account size, risk as a % or an amount, lot size, *Always show stats*), *Coordinates* (price and time per point as the tool has them, in the chart's time zone; a typed time moves to its bar's open) and *Visibility*. Reference tools keep an *Advanced settings* button for tables, images and every other property.
- **Visibility on intervals:** the eye in the style bar opens the *Visibility* tab: seconds to months, each on or off with a from–to range, and the quick picks *Only 4h*, *4h and above* and *All* (for the chart's timeframe). On other intervals the drawing is not drawn, hit or selected, the *Objects* list dims it, and the eye stays lit while it is restricted.
- **Defaults and templates:** the star makes the drawing's look the default for new drawings of its tool. The template button saves the look under a name (*Keep text* when the drawing has text), applies or deletes a template, *Apply default*, *Reset to default* (the tool's standard look), *Forget default for new drawings*, and exports or imports every template and default as a JSON file. They are kept in this browser.
- **Modes and bulk actions:** the pencil keeps a tool armed after each drawing. *Lock all* and *Hide all* are modes: turning them off restores each drawing's own lock and visibility. The trash button and the chart's right-click menu *Remove drawings* (locked drawings stay; one undo step brings them back).
- Drawings are saved per instrument by time and price, in this browser, and every workspace that charts the instrument shows them; drawings of a removed tool are kept as unsupported. Drawings saved by older versions are upgraded when read; ones saved by a newer version are kept unchanged. Every chart of an instrument shows the same drawings live, also in pop-out windows and other tabs, and an edit made on one chart never overwrites another's.
- **Engine studies** are computed by the engine, never the browser. *Anchored VWAP*: click one bar; *Band 1–3* add 0.5σ–3σ bands. *Regression channel*: click the first and last bar; *Deviations* 1σ–3σ, *Pearson's R*. They run the built-in *VWAP* and *Linear Regression Channel* scripts from the anchor bar, update on anchor moves and bar closes, follow replay and accept anchors up to 5,000 bars back; a farther anchor shows a notice instead of values drawn from the wrong bar. The two *volume profiles* (rows, up and down volume, point of control, 70% value area) count the volume of the loaded bars in the browser until the engine has a volume-profile study; without volume they show only their range.

## Indicators

Indicators are Python scripts run by the market engine, never by the browser: the built-ins, plugin indicators the operator installed and your own scripts all work the same way. A new chart starts with **EMA**, **Volume Delta** and **Pivot points**.

With a market engine the built-ins are TradingView's standard indicators as OpenTern lists them, about a hundred: moving averages (SMA, EMA, WMA, HMA, ALMA, KAMA, ribbons and crosses…), bands and channels (Bollinger Bands, Keltner, Donchian, Envelope…), trend (ADX, Ichimoku, Parabolic SAR, Supertrend, VWAP, Zig Zag, pivot points, auto Fibonacci…), oscillators (RSI, MACD, Stochastic, CCI, Williams %R…), volatility (ATR, historical volatility, standard deviation…) and volume (OBV, MFI, CMF, volume profiles…), each with TradingView's default inputs, colours, levels and fills. The engine computes them in Rust. Besides them the engine keeps *Anchored VWAP*, *Anchored Regression Channel* and *Volume Delta*.

Charts saved before this catalogue keep working: a study of a retired id (such as *Bollinger Bands* saved as `builtin:bollinger_bands`, or *Pivot points* as `builtin:pivot_points`) moves to the built-in that replaced it when the catalogue loads, with its inputs, plot colours and level values carried over, and *SMA* and *EMA* studies saved without a length keep their old length 20 (the built-ins default to 9).

DEMO mode, which has no engine, offers the nine indicators below.

| DEMO built-in | Draws |
|---|---|
| EMA, SMA | Moving average line (default length 20) |
| VWAP | VWAP restarting each session, week or month (or from a time) with optional ±σ bands; also the *Anchored VWAP* drawing tool |
| Linear Regression Channel | Least-squares channel over the last bars or from an anchor; also the *Regression channel* drawing tool |
| Bollinger Bands | Basis (SMA 20) and bands 2 standard deviations away, shaded between |
| RSI, ATR | Own pane; RSI with its upper, middle and lower bands |
| Volume Delta | The [*Delta %* pane](#delta) |
| Pivot points | Floor pivots P, R1–R3 and S1–S3 of the previous day, week or month (*auto* picks the next period above the chart), drawn as labelled dashed lines for each period; the first touch of a level raises an alert on that bar |

DEMO also lists two **Pine samples** (category *Pine samples*): *Pine MA Ribbon* (two EMAs with a two-colour ribbon fill, a stepped trend line, cross shapes, a red background in down trends, a label, a line, a box and a table on the price pane) and *Pine Oscillator* (RSI with columns, dashed levels and a level fill in its own pane, and overbought marks on the price pane). DEMO computes their outputs in the browser to show how Pine scripts look on the chart; with a market engine you run your own Pine scripts (see [Pine scripts](scripting/PINE_SCRIPTS.md)).

### Pine studies on the chart

A Pine study draws as it does on TradingView:

- **Plots** in every style: line (bridging `na` gaps), line with breaks, step line (with diamonds at changes, or with breaks), histogram and columns from their base, area (with or without breaks), circles and cross (optionally joined). Each bar keeps the colour the script gave it; an `na` colour leaves that bar out. `offset` shifts a plot, `show_last` keeps only the newest bars, `trackprice` draws a dotted line at the last value, and a plot's `display` decides whether it is drawn, shown in the legend, in the data window and on the price scale.
- **Fills** between plots or levels, with per-bar colours and gradients; **levels** (`hline`) across the pane; **backgrounds** (`bgcolor`) behind the candles; **bar colours** (`barcolor`) over the chart's candles; **shapes, characters and arrows** (`plotshape`, `plotchar`, `plotarrow`) above or below the bars, at the top or bottom of the pane or at a price; **candles and bars** (`plotcandle`, `plotbar`).
- **Drawings**: lines (dotted, dashed, arrows, extended), labels (every bubble and shape style, text size, alignment, colours), boxes (border, extension, text inside), tables (anchored to a corner of the pane, merged cells, cell colours, sizes and alignment), polylines (curved, closed, filled) and linefills. Hover a label or a table cell that has a tooltip to read it.
- A study in its own pane puts outputs marked `force_overlay` on the price pane.
- The legend and the data window show each value in the script's format (`format.percent`, `format.volume`, `precision`) on the hovered bar, `offset` included; *Precision* in the Style tab overrides it.
- The Style tab lists the plots, shapes and candles a script lets you edit (`editable=true`): hide one or change its colour.
- While the market is open the study re-runs on the forming bar every few seconds and repaints in place.
- A runtime error (from `runtime.error()` or a failing built-in) shows in red under the study's legend row with its line; **Logs** opens the Pine Logs panel.

The **Pine Logs** panel (bottom panel) lists the `log.info`, `log.warning` and `log.error` messages of the active chart's Pine studies, newest first, with the bar time, the bar index, the source line and the study, and each study's runtime error. Filter by level, by study or by text. An entry of the forming bar is marked *forming bar*: the next run replaces it.

The **legend** at the chart's top left lists each study with its inputs and its plot values (the status line, e.g. *EMA 20 close 0 101,234.50*): the values of the bar under the crosshair, else of the latest bar, in each plot's colour.

- ⚙ opens its settings in three tabs. Every change shows on the chart at once; **Save** keeps it, **Cancel** (or Escape, ✕ or a click outside) puts back the settings the dialog opened with, and *Reset to defaults* restores the script's defaults. Settings apply to this chart only.
  - *Inputs*: the inputs the script declares, by group; inputs a script puts on one `inline` row share a row, and ⓘ shows an input's tooltip. Each typed input (a Pine `input.*`, a Python `Input(kind=...)` or a Rust `.kind(...)`) has its control: numbers step by the script's `step` within `minval`/`maxval` (also with ↑/↓), `options` and enums are lists, a source lists the bar sources, a timeframe lists the intervals (*Chart* is the chart's own), colours have a picker and an opacity, a time is a date and time in UTC, a session is `HHMM-HHMM` (with optional `:days`), a text area is several lines, and a symbol is typed as `EXCHANGE:SYMBOL`. A script whose inputs ask for confirmation (`confirm = true`) opens this tab as soon as it is added to a chart. The study runs again with every change.
  - *Style*: the script's style inputs; each plot (show or hide, colour, width, plot type — line, step line, area, histogram, columns, circles or cross — and line style); each level (show or hide, value, colour, line style); each fill (show or hide, colour, opacity); and the outputs: *Precision* (default or 0–8 decimals of the legend, data window and scale values), *Labels on price scale* (each plot's last value at the right edge), *Values in status line* and *Inputs in status line*.
  - *Visibility*: the chart intervals the study shows on — seconds, minutes, hours, days, weeks and months, each on or off with a from–to range. On an interval it is hidden on, the study is neither run nor drawn and its legend row is dimmed.
- `{}` shows the public Python source of a built-in (plugin source stays protected) or opens your own script in the editor.
- 👁 hides the study and keeps its settings; ✕ removes it.
- An error (for example missing candles) is shown under the study's row.

The *Data window* lists, besides OHLC, change, volume and compared closes, every visible study's values on the hovered bar, including values a script lists only there (such as the volume delta's buy and sell volume and coverage). A study from a plugin package follows that package's licence; ask your operator.

### Delta

The *Delta %* pane shows each bar's buy minus sell volume as a share of its volume. Bars are **true** (solid: venue taker volume, or on stocks trades classified against the quote with Lee-Ready) or an **estimate** from lower-timeframe bars by candle direction (translucent); a table in the pane names the method and coverage of the last bar, and an estimate below the minimum intrabar count or volume coverage is left empty rather than guessed. Intrabars are fetched only for the bars on screen that need them. ⚙ *Volume Delta* → *Use venue buy volume* off forces the estimate; *Intrabar timeframe* picks its resolution. Seconds bars and true delta need trade history:

| Venue | Trade history |
|---|---|
| Binance | Daily archive (next day, about 07:30 UTC), REST 48 h, recorded trades |
| Bitget | Archive (UTC+8 days, about a day late), REST 90 days, recorded trades |
| Lighter | Archive from 2025-01-17 (about 7 h after each UTC day), REST about 53 min, recorded trades |
| MEXC, Hyperliquid | Recorded trades only |
| TWSE, TPEx | None on official data; newest 5 sessions with SinoPac data |
| US stocks | Last 30 minutes |

Unrecorded time shows as a gap, never as invented bars.

### Script editor

The *Script editor* panel edits your own scripts in Python, Pine Script® v6 or Rust.

- **New scripts.** Pick the *Language* (Python, Pine Script v6 or Rust), then *New indicator*, *New strategy*, *New library*, *New filter* or *New alert*; each starts from a generic template of that role. Rust has no library role — the engine builds none — so *New library* is unavailable on a Rust tab. A Pine script's name, overlay and inputs come from its `indicator()`, `strategy()` or `library()` declaration and its `input.*` calls, so those fields are read-only in a Pine tab.
- **Writing Pine.** The code view highlights keywords, types and qualifiers, built-in namespaces, functions, variables and constants, your own types and the `//@` annotations, and indents the bodies of `if`, `for`, `while`, `switch`, `type`, `enum` and functions. Completion offers every built-in of the v6 reference with its parameters, a namespace's members after its dot (`ta.`, `input.`, `chart.point.`), your functions, variables, types, enum members and the fields of a value of your type, the methods of a value's type (`levels.push`), the named arguments of the call you are in (`title = `) and the annotations after `//@`. Inside a call, signature help shows the parameters with the current one underlined and its type; hovering a name shows its signatures or type and links the reference manual (your functions show their `//@function` and `//@param` notes).
- **Writing and running Rust.** A Rust tab starts from a template of its role and keeps an outline of its definitions. Authoring is always available; running needs the operator's Rust script sandbox — `JOSEPH_SCRIPT_RUST_DIR` pointed at a writable directory with a `wasm32` toolchain — which the editor reports as *Rust script sandbox enabled*, or, while it is off, *Authoring is available. Running Rust needs the Rust script sandbox*. Rust runs in the build sandbox's Wasm runner, not the isolated Python runtime, on the chart's closed bars, and a Rust strategy's fills are simulations like every other script's.
- **Problems as you type.** A short pause after typing checks the Pine script with the market engine's compiler. Errors and warnings are underlined in the code and marked in the gutter, listed under *Problems* with their line, column and code (TradingView's code such as `CE10101` where there is one), and counted in the status bar; click one to jump to it.
- **Saving and running.** ⌘S saves a new immutable version; *Version* and *Load version* open an earlier one. ⌘Enter saves if needed, runs the script on the chart's closed bars and puts or updates it on the chart. Pine needs no isolated Python runtime; a Pine strategy's properties are its own.
- **Importing `.pine` files.** *Import .pine* in the editor, or dropping `.pine` files on the editor, saves them as your scripts; so does *Import* in the indicator picker, which also takes `.py` files. Each file's role comes from its declaration and its id from its file name (a library's from its `library()` title, so `import me/<title>/1` finds it). Libraries are saved first; a second file for the same id is left out; a file whose id is already one of your scripts adds a new version only after you confirm, otherwise it is skipped. The report lists each file as *created*, *updated*, *unchanged*, *failed* or skipped with the reason.
- **DEMO mode** keeps Pine scripts for the session. It checks them for unknown functions and arguments and reads their declarations and inputs, and can put them on the chart, but it cannot compile them fully or run them: connect a market engine for that, and for Python and Rust scripts.

See [Pine scripts](scripting/PINE_SCRIPTS.md) for what Joseph runs.

## Watchlist and screener

- **Watchlist:** named lists, saved by the market engine for your user, so they follow you to other browsers and the desktop app (in DEMO mode they stay in this browser). The strip of list names switches lists; the list menu creates, renames, clears and deletes a list and adds a section. Sections fold with a click on their heading; double-click renames one. Drag a row to reorder it or to move it into another section (Alt ↑/↓ also moves the focused row). Each row's **⋯** menu opens the chart, adds an alert, flags it, moves it to a section or removes it. A row also carries a **flag** in seven colours at its left edge: click the glyph (or *Flag…* in the menu) to pick one and click a set flag to remove it; a flag belongs to the symbol, so it shows in every list that holds it. US stock and ETF rows (Nasdaq, NYSE, Cboe BZX) carry a session badge — the session state with a sun or moon glyph, the session price and its change against the previous or regular close, and the as-of time and source in its tooltip; it refreshes every 30 seconds and stays hidden when the deployment has no session feed. The panel's own search stars a result with the star button or Shift+Enter, like the symbol search. Up to 50 lists of up to 1,000 instruments each. *Qualified perpetuals* instead lists, read-only, the perpetuals that pass the built-in *Liquidity qualification* filter, rescanned every five minutes. Columns *Last*, *Chg*, *Chg %*, *Vol*, *Mark*, *24h*, *Turnover*, *Spread*, *Fund 8h*, *OI*, *Data*; pick them with the column button, click a header to sort. Agents reach the same lists through the `market_*_watchlists*` MCP tools.
- **Screener:** pick the *universe*: one of your watchlists, a venue's preset list (crypto majors, US and Taiwan large caps, the DEMO instruments) or every instrument of a venue (optionally one market type and a search, the most active by 24h turnover first), and the *Max symbols*. Every row shows *Price*, *Change*, *Change %*, *Volume* and *Perf 1W*, *1M*, *3M*, *6M*, *YTD* and *1Y* from daily bars. *Add column* adds up to 15 value columns: search the built-in indicators and your scripts, then set the column's inputs, timeframe and the plot (or alert condition) it reads; a Filter script's column is 1 when it matches. *Filters* (all must match) compare any column with a value, a range or another column, or look for a cross above or below within the last 1 to 20 bars; *Closed bars* leaves out bars still forming. **Pine Screener** mode takes a saved Pine indicator: its plots shown in the Pine Screener (`display.pine_screener`, the default) and its `alertcondition()`s become columns and filter targets. *Scan* shows progress and can be cancelled; click a header to sort, hide columns from the column menu, and *Retry failed* evaluates unavailable and failed instruments again. Long lists scroll smoothly (only visible rows are drawn); a click on a row opens the chart. Instruments without the data a column needs are listed as *unavailable* with the reason, never as matches. *Save* keeps the setup (universe, columns, filters, sort, hidden columns, mode) on the server for your user (in DEMO mode, in this browser); earlier browser presets become saved setups the first time the panel opens. Agents run screens with the `market_*_screens*` MCP tools; see [Screener](SCREENER.md).

## News and order flow

Two side-panel widgets follow the active chart's symbol.

### News and sentiment

The *News* tab shows the licensed Marketaux feed and the news-driven sentiment verdict for the chart's ticker: the headline list — outlet and age, newest first, repeats removed — above a sentiment verdict (a bullish, bearish or neutral badge with the signed mean score, the article counts and the top articles). *Refresh* reloads it and the feed also refreshes every five minutes; links open in the browser. The feed needs the market engine's `JOSEPH_MARKETAUX_API_KEY`. Without it the engine answers *not configured* and the widget reports the failure rather than an empty list, a spent daily budget degrades to the engine's freshness note, and DEMO mode refuses outright — licensed headlines are never fabricated. The same feeds reach agents through `market_get_news` and `market_get_news_sentiment` ([MCP capabilities](MCP_CAPABILITIES.md#news-and-sentiment)).

### Order-flow depth ladder

The *Order flow* tab shows the depth ladder of the selected instrument's venue order book: ask and bid rows with their price, size and the side's running total behind a depth bar, the mid and spread between the best bid and ask, and a Live, Stale, Reconnecting or Connecting status with the venue and the book's age. It follows the chart's symbol, merges the engine's live `orderbook` stream with a REST refresh every five seconds, and runs only while its tab is open. DEMO serves a made-up ladder; a market the engine serves no book for shows the honest *No free order book for this market*. Price grouping, a value/coin toggle and a delta tab are not built yet. Agents read the same book through `market_get_market_orderbook`.

## Agent chat and approvals

The *Agent* tab (side panel, after News) reads and drives the Joseph
desktop app's local agent bridge. The bridge runs a coding agent CLI
installed on your computer — **Claude Code**, **Codex** or **Hermes**
(Hermes selects its profile in the desktop app's settings) — with its
own sign-in; it is off by default, turning it on asks a native dialog,
and no Joseph session token ever reaches the CLI. The agent is not
trade-capable by default: its execution tools need an explicit
trade-scope grant and the platform's existing gates are never bypassed.
The panel itself never places an order.

Availability is honest in every deployment: the hosted web terminal
reports that the agent needs the desktop app, and DEMO refuses the
reads instead of fabricating a status, a conversation or an approval.
The desktop app's command surface and the approvals stance are
documented in the [desktop shell doc](migration/DESKTOP.md#agent-surface-and-approvals).

### Status board

The board answers one sentence per row — the market feeds' health, the
open positions with their single-account P&L, the armed alert jobs and
the on-screen selection — above the bridge's own status: the wired
backend (and the Hermes profile when one is selected), or the honest
*desktop-required*, *bridge-off* or *bridge-disabled* states. It
refreshes every minute and on demand, and a ready status older than
three missed cycles reads stale rather than pretending to be current.

### Conversation

The conversation is a chat thread over the desktop bridge's agent
session. Answers stream in as they are generated; tool calls pair with
their results by call id; queued turns show their queue place and a
drained turn folds into an honest notice. The thread is feature-level:
it survives tab switches, and while the panel is closed an unread turn
dots the Agent tab. Nothing is persisted — the thread, the unread
counts and the badge live only in the page.

### Execution with approvals

The *Execution with approvals* section is its own thread for running
the agent where dangerous commands stop at your decision. When a turn
flags one, an approval card arrives showing the **full command**, the
agent's description and **exactly the options the request offered** —
deny is always reachable and there is no auto-approve path. The turn's
deadline is paused while a card waits, and the card says so; if nobody
answers, Hermes self-denies after its approvals timeout. A card whose
session ended or whose turn is gone is cleared with an honest note that
the card stopped waiting and the request was never answered — clearing
sends nothing to the agent. All four resolutions render back on the
card (your answer, the timeout self-denial, the server going away, the
host denying an unmappable request), and a refused answer keeps the
card open. While the panel is closed, a waiting card dots the Agent
tab with its count (*1 pending approval* / *N pending approvals*),
outranking the conversation's unread news because a waiting card is a
decision you owe; the badge only counts and names — it can never answer
a request. Opening the panel clears the dot.

## Strategies and alerts

Strategies are Python, Rust or Pine `Strategy` scripts. Built-in and catalog strategies always run; owned ones gate on the runtime the engine reports — Python needs the Docker runtime, Rust the build sandbox (`JOSEPH_SCRIPT_RUST_DIR`), and Pine runs in the Market service — and DEMO refuses owned runs.

1. *Strategy* → pick a script: the built-ins *EMA Trend Long*, *RSI Reversion Short* and *Pivot Bounce Long*, installed plugin strategies, or your own Strategy scripts.
2. Edit the inputs the script declares (lengths, thresholds, stop and target settings, cooldown).
3. *Backtest* (below) shows how the inputs behave on the active instrument.
4. Activate on the active instrument and timeframe as **Alerts only**, **Paper trading** or **Shadow** (record only). *Automatic live* is locked: it needs an execution-engine deployment with limits, scoped consent and LIVE enabled on the server.
5. *Activations* lists each activation with its mode, last evaluation and errors; *Pause* and *Resume* it. *Recent signals* shows its entries and exits.

An activation evaluates bars that close after it was created or resumed, never history, also not after a server restart. An order the strategy queues on a newly closed bar becomes an entry or exit signal carrying the strategy's stop and target; Paper and Shadow entries go to the execution engine, where a deployment of the activation's strategy version sizes and places them. A built-in's *Open source* shows its code; *Copy to my scripts* saves it as your own editable script. Editing a script creates a new version, which existing activations keep ignoring until you activate it again. Your own scripts run only when the server enables the isolated script runtime.

- **Alerts:** strategy entries and exits and alert events with kind, instrument, side, R:R and data source; click the kind for the message, the alert's condition name, the entry, stop and target, the mode and the severity. *Show on chart* jumps to the bar. Filter *Entries*, *Exits* or the *Alert log* (the events of your alert jobs); sort by time or R multiple. *Acknowledge*, *Snooze* and *Dismiss* are local.
- **Alert manager:** *Create alert* is a *Script alert*, a *Price alert* or (from the chart) an alert on an indicator. A script alert picks a condition — a built-in alert (*Price crossing*, *Price channel*, *Moving average cross*, *RSI overbought / oversold*, *Volume spike*, *Percent change*, *New high or low breakout*) or one of your alert, indicator or strategy scripts — with its inputs and history. A price alert compares the last price (or open, high, low, HL2, HLC3, OHLC4) with a value: *Crossing*, *Crossing up*, *Crossing down*, *Greater than* or *Less than*. Both take the symbol, timeframe, the *Trigger* (*Only once*, *Once per bar*, *Once per bar close* or *Every time*, at most once a second), when it *Expires*, a *Message* with placeholders such as `{{ticker}}` and `{{close}}`, the notification destinations and whether it is enabled. *Once per bar close* checks every newly closed bar; the others watch live prices, including the forming bar. Matches go to the alert log and the chosen destinations, never to trading. The list shows each alert under its message's first line with the condition below, its trigger, status (*Active*, *Paused*, *Triggered*, *Expired* or *Error*), fire count and last fire. *Pause*, *Enable* or *Restart*, *Edit* and *Delete* manage it ([details](scripting/ALERTS.md)).
- **Notifications:** Telegram, LINE, e-mail or an HTTPS webhook, filtered by kind (strategy entries, strategy exits, alerts) and severity, with quiet hours (critical alerts still arrive). *Not delivered*: the server has no credentials for that channel. At the top, *In the app* sets the pop-up card, the alert sound (*Tone*: Chime, Marimba, Harp, Ping, Beep or Alarm, with *Play*; *Repeat*: until you stop it, once, 2, 3, 5 or 10 times; *Volume*; *Mute for now*) and the look of alert lines on the chart (shown or hidden, colour, style, width).

#### Alerts on the chart

- **Create:** press **Alt A** (a price alert at the pointer's price, or at the last price when the pointer is off the chart), use the **Alert** button in the top bar, right-click the chart and choose *Add alert at …*, or click the **+** that follows the crosshair at the right edge of the chart. The dialog opens as a *Price alert* crossing that level, rounded to the tick.
- **Alert lines:** each active price alert of the chart's symbol is a dashed line with its tag on the price scale (paused alerts are grey). Drag the line or its tag to move the alert; the move is saved at once and re-arms the alert. **Ctrl Z** (or the *Undo* in the notice at the top right) undoes the move and **Ctrl Shift Z** redoes it, until you click elsewhere. Click a line or its tag on the price scale to edit the alert; right-click it for *Edit*, *Pause* or *Resume*, and *Delete*.
- **From an indicator:** the bell in an indicator's legend row creates an alert on it: one of its plots *crossing*, *crossing up*, *crossing down*, *greater* or *less than* a value or another plot, one of its Pine `alertcondition()`s, or *Any alert() function call*. The alert runs on the server with the inputs the indicator has on the chart.
- **When an alert fires:** a card at the top right names the alert, its message, symbol and time, and the alert's sound rings (its own *Sound* and *Repeat* from the dialog, else your defaults). The bell on the card stops the sound and keeps the card; × stops it and closes the card; clicking the card shows the bar on the chart. A silent card closes after 30 s unless the pointer is on it. The bell in the status bar mutes every alert sound. A device notification's *Stop sound* button (or clearing it) stops the sound in every open Joseph window; with the app closed, the device's own notification sound plays instead. In DEMO, *Fire (demo)* in the Alert manager fires an alert now to try this.

## Backtests

*Strategy* → *Backtest* runs the selected script with the edited inputs on the active instrument and timeframe over the latest closed bars. Every strategy, Python, Rust or Pine, runs on the same TradingView-style broker emulator: market orders fill at the next bar's open, limits, stops and brackets along the bar's price path, with commission on every fill; the built-ins exit at the next open after a bar trades through their stop or target. Every order fill raises an alert like TradingView's strategy tester, rendered from the script's alert-message template ([Order alerts](scripting/STRATEGIES.md#order-alerts)). The *Strategy properties* set the capital, order size, commission, slippage and the rest ([Strategies](scripting/STRATEGIES.md#properties)). The tab reports return, drawdown, fees, the number of trades and win rate, the equity curve and every trade; *Show on chart* marks entries and exits on charts of that instrument and timeframe, and *Open report* opens the backtest in the [Strategy Report](#strategy-report). *Add to chart* puts the strategy on the active chart with the edited inputs, where it reruns with the chart and drives the report. *Parameter sweep* below the controls runs the strategy once per grid point of two declared inputs — at most 16 studies on one candle fetch — and tiles net profit, Sharpe or max drawdown per parameter pair in a heatmap; *Keep runs in history* stores every study of the sweep in the backtest history. *Walk-forward validation* below it splits the history into folds (2–10, train share 0.5–0.9) and runs the strategy in-sample and out-of-sample on each, scoring how well the test window held up against the train window: a verdict band (ROBUST, MODERATE, WEAK or OVERFITTED) with the robustness score, the out-of-sample aggregate against buy-and-hold and a per-fold table. The engine runs every slice with the strategy's warmup history in front of it. *History* lists the tenant's stored runs newest first — script, instrument, timeframe and headline metrics — where *Open report* opens a stored run in the Strategy Report, *Delete* removes it, and ticking up to four runs compares them side by side: parameter diff, metrics table and equity overlay. Live activations use the same simulator. DEMO results are labelled sample data; DEMO mode adds a generic *SMA Cross (sample)* strategy that returns a full Strategy Report and seeds a small run history so the *History* tab has something to try.

### Strategy Report

*Strategy Report* (bottom panel) shows the report of a strategy on the active chart, of the Strategy panel's backtest or of a stored run from the panel's *History* tab; pick one in *Strategy*. Every strategy returns the full report.

| Tab | Contents |
|---|---|
| *Overview* | Total P&L, max equity drawdown, total trades, profitable trades and profit factor, and the equity chart |
| *Performance* | Net profit, gross profit and loss, commission, buy & hold return, max equity run-up and drawdown, max contracts held, open P&L and trades, strategy outperformance, in *All*, *Long* and *Short* columns |
| *Trades analysis* | Winning, losing and even trades, percent profitable, average, largest and bars-in-trade figures per side |
| *Risk/performance ratios* | Sharpe, Sortino, profit factor, CAGR, return on initial capital and on the account size required, close-to-close and intrabar run-up and drawdown with their averages, return of max drawdown, margin used and efficiency, margin calls and liquidations |
| *List of trades* | Each trade's exit and entry: type, signal, date, price, contracts, profit, cumulative profit, run-up and drawdown. Click a column title to sort; click a trade number to show its bar on the chart |
| *Properties* | Trading and backtesting range, symbol, inputs and the strategy properties the run used |

The currency and *%* buttons show money metrics as amounts, percentages or both. *Export trades CSV* saves the List of trades with TradingView's columns; *Export metrics CSV* saves every metric with its All, Long and Short values; *Export report XLSX* bundles the whole report in one workbook — Metrics (every tab with its All, Long and Short values), Trades (TradingView's columns) and Properties (the settings the run used). Cells that look like spreadsheet formulas are neutralised.

**Equity chart.** The legend turns *Equity*, *Buy & hold* and *Drawdown* on and off; *Absolute* or *Percent* switches money and percent of initial capital, and *Log scale* applies when every value is above zero. Drag across the chart to zoom in: a row shows that range's P&L, max drawdown and trades closed. The mouse wheel zooms too; double-click or *Reset zoom* goes back. Hovering shows the bar's equity, buy & hold, drawdown and the trades closed on it; a click shows that bar on the price chart. The worst drawdown is shaded in the drawdown strip.

**Monte Carlo.** The Metrics tab's Monte Carlo section is the fan chart of the closed trades' permutation, a Joseph extension beyond TradingView: the closed trades' profits are fixed but their order is unknown, so the report permutes the order 1,000 times with a fixed seed. The chart shows the P5, median and P95 of the equity after each trade, with the risk of ruin and the final-equity and max-drawdown distributions as tiles. A run without closed trades shows a note instead.

**Rolling windows.** The Metrics tab's last-but-three section charts the rolling windows of consecutive closed trades (30 by default) and of consecutive bars over the equity curve (100 by default), slid one trade or one bar at a time: each window's net profit, win rate, Sharpe or Sortino, so you can see where in the run the strategy earned or lost its money. Switch the metric with the *Sharpe*, *Sortino*, *Win rate* and *Net profit* buttons. A run without enough data for either window shows a note instead.

**Seasonality.** The Metrics tab's third-to-last section shows when the run made and lost its money, in UTC: the realized profit and loss by month and year as a calendar heatmap (rows are years, columns months, cell colour the net profit), by weekday as bars around a zero line, and as an entry grid cross-tabbing entry hour and weekday. Hover a cell for its net profit, trade count and winners. A run without closed trades shows a note instead.

**Trade outcomes.** The Metrics tab's second-to-last section measures the run's tail risk and drawdown pain: the VaR and CVaR tiles of the closed trades' returns and of the equity's returns at 95 percent, the recovery factor (net profit over the max drawdown), the pain index (the mean drawdown from the equity curve's running peak) and the ulcer index (its root mean square drawdown depth). Below the tiles: the closed trades' duration histogram, a scatter of every trade's worst open loss (MAE) against its best open gain (MFE), and the position over the equity curve — the time in market. A run without bars shows a note instead.

**Benchmark comparison.** The Metrics tab's last section compares the run against a benchmark symbol: the beta, the alpha and the information ratio tiles, and the strategy's equity overlaid on the benchmark's, normalized to the run's initial capital. A run names its benchmark through the API's `benchmark_instrument` field (strategies only); the service fetches the symbol's closes and aligns them with the run's bars. A run that names no benchmark shows a note instead.

**Strategy properties.** *Strategy properties* opens the strategy's properties, each starting at the value the strategy runs with (its `strategy()` declaration unless you changed it): initial capital, base currency, order size (contracts, cash or % of equity), pyramiding, commission (%, per contract or per order), slippage in ticks, margin for long and short positions, recalculation (*After order is filled*, *On every tick*), fills (*Use bar magnifier*, *On bar close*; runs always use standard OHLC bars) and a backtest range in UTC, which runs the strategy on the bars inside it only. *Style* sets the execution marks: *Trades on chart*, *Signal labels*, *Quantity* and the long, short and exit colours. *OK* reruns the strategy; *Reset to script values* drops every change. Python and Rust strategies refuse *After order is filled*, *On every tick*, *Use bar magnifier* and another base currency, which only Pine strategies support yet. A strategy on a chart saves its properties with the chart in the workspace; the Strategy panel's backtest keeps them per strategy in this browser.

**Execution marks.** A strategy on the chart marks each fill with an arrow at its price: buys below pointing up in the long colour, sells above pointing down in the short colour, exits in the exit colour. Labels give the signal name and the signed quantity; a reversal is one arrow with the total quantity and both signals. Marks follow bar replay.

### Multi-backtest

*Multi backtest* (side panel) runs one Strategy script over many instruments in a single operation — preset groups, watchlists or an explicit selection — and returns every instrument's own Strategy Report plus one pooled aggregate report. Each instrument runs through the unchanged single-instrument path, so its report is identical to running that instrument alone; the engine computes the aggregate in Rust and reuses the pinned metric conventions ([contract, group semantics and the aggregate's sections](MULTI_BACKTEST.md)).

**Launch.** Pick the *Strategy script* (built-ins, plugins and your own scripts), the *Timeframe* and the *Closed bars* per instrument (50–2000, default 500). *Properties…* opens the same strategy-properties dialog as the single-instrument backtest and the panel labels the applied settings; every property field now reaches the runs — the initial capital, order size and type, pyramiding, commission (%, per contract or per order), slippage in ticks, margin, recalculation and fill overrides ride along as the single-run strategy properties (the initial capital and a percent commission also fill the request's own `initial_equity` and `commission_bps`), the base currency pools the curves as the account currency instead of overriding the strategy's, and the UTC backtest range bounds every run; the panel has no script-inputs editor, so the runs use the script's default inputs. *Run multi-backtest* stays disabled until a script and at least one instrument are selected; the launch call returns at once with the new run id while the batch works in the background. The engine runs at most two multi-runs at once and refuses a further launch until one finishes.

**Instrument picker.** Market-group tabs (*All*, *Crypto*, *FX, commodities & RWA*, *Taiwan stocks*, *US stocks*, *India stocks*, *Bonds & rates*) and a *Venue* filter narrow a search over every connected venue; each result is one venue's contract with a checkbox. Group chips list the presets (*Crypto majors*, *Crypto top N*, *S&P 500*, *US equities*, *TW equities*, *Perpetuals*, *Treasury rates*) next to your own groups; clicking a chip resolves it and folds its members into the selection, labelling the count and the resolution time in UTC — *Crypto top N* carries a membership-cap field, and a group whose rule needs runtime data the deployment lacks is refused with the reason, never a silent empty group. *Import from watchlist* appends a saved list's instruments. The selection is de-duplicated across every source; *Selected N* removes rows one by one or *Clear all*.

**Progress.** While the run works, the panel polls once per second: a done/total line and one row per instrument — *pending*, *complete* or *failed* with its error entry, since a failing instrument never aborts the batch. Completed rows carry the stored single-run id and an *Open report* button into that instrument's Strategy Report; *Open aggregate report* opens the Multi Report once the run completes. *Cancel run* appears while the batch works and stops it: the engine marks the run `cancelled` and abandons the instruments still working — a cancelled run keeps no outcome entries, because a batch keeps its outcomes only when every instrument finishes — the history lists it as cancelled with zero completed, and cancelling a finished run changes nothing. A server restart marks every in-flight run failed.

**Multi Report.** The *Multi Report* bottom panel opens from the progress view, either history list or the Strategy panel's *History* tab, and keeps two tabs:

| Tab | Contents |
|---|---|
| *Summary* | Headline tiles (instruments, net P&L, trades, wins, losses, win rate, profit factor, average win and loss, best and worst trade, max drawdown, Sharpe, Sortino, volatility, CAGR), the pooled-equity chart, the leaderboard (best and worst instrument per metric), contributions by symbol, sector and venue, breakdowns by asset class, venue and market type plus daily to yearly P&L bars, the correlation heatmap with the average pairwise correlation and diversification score (capped at 100 instruments), tag statistics by exit reason and direction, exposure, open trades and drawdowns |
| *Per symbol* | One row per instrument — id, venue, asset class, net P&L, trades, win rate, profit factor, max drawdown, Sharpe, the metric columns sortable; *Open report* opens the instrument's stored Strategy Report, *Show on chart* selects it, and a failed instrument shows its error |

**Pooled equity.** The pooled curve sums each instrument's equity: every instrument keeps its own initial capital and no cash moves between instruments, so the pool describes a sum of independent runs, not a simulated shared-cash portfolio, and its risk metrics (drawdown, Sharpe, Sortino, volatility, CAGR) belong to that summed curve. Equity is pooled raw in the account currency — an instrument quoted in another currency is summed as-is and flagged with a warning on the run, never converted — and a curve longer than the bundle cap is stride-sampled to 5,000 points with a note.

**History.** *Multi-run history* (side panel) lists the tenant's stored multi-runs newest first — created, script, completed/total instruments with the failed count and status — where *Open report* opens the Multi Report and *Delete* removes the stored run; the Strategy panel's *History* tab lists the same runs under *Multi runs*. The groups behind the chips and the runs themselves are served over REST (`/v1/instrument-groups` for group membership, `/v1/backtests/multi` for launching, listing, reading, cancelling and deleting runs); [Multi-instrument backtests](MULTI_BACKTEST.md) documents the contract.

**DEMO.** In DEMO the panel lists the preset groups with synthetic memberships, seeds a small multi-run history and runs launches as synthetic background jobs; nothing survives the session.

## Trading

### Accounts

The *Accounts* tab shows each account's connection, modes, equity and settled/unsettled cash; credentials stay on the server. Orders route to an account serving the instrument: the crypto venue's, Interactive Brokers (US), SinoPac (Taiwan), or the USD and TWD paper accounts. Cathay shows *Awaiting API SDK* and takes no orders.

### Order ticket

1. Choose the account and mode: **Paper**, **Shadow** (records only) or **Live**.
2. Set side, type (*Market*, *Limit*, *Stop*, or *Stop limit*, whose trigger price arms a limit order; the ticket lists only the types the account accepts), quantity (or *Size from risk*), leverage, reduce-only, SL and TP.
3. **Preview** shows rounded values, notional, fee, margin or cash, slippage, whether the stop is venue-native or software-managed, and every risk check.
4. Confirm with the button naming the exact action. Any edit invalidates the preview; a double-click sends once.

Right-click the chart to order at that price; drag draft lines to change price, SL or TP, or an open order's line to propose an amendment. *Unknown, reconciling*: the outcome is being checked; nothing is resent.

On the chart, a working order's tag has a **×** that asks to cancel it, and the position's tag shows the live profit or loss at the current price (*Long 0.010 · P&L +12.50*) with a **×** that closes the whole position with a reduce-only market order. Both open a confirmation in the order ticket (*Cancel order*, or *Close position* after the engine's preview); nothing is sent before you confirm. Each fill shows a notification such as *Bought 0.01 BTCUSD at 95,000.5 (paper)*. In bar replay the buttons are hidden.

**Stocks and ETFs:** whole shares, no leverage or attached SL/TP; cash accounts cannot sell more than they hold. IBKR offers market, limit and stop with DAY, GTC or IOC; SinoPac market and limit with DAY, IOC or FOK. Taiwan *Odd lot (零股)* (1–999 shares) is limit DAY only; prices must be within ±10% of the previous close (except most bond ETFs and new listings). In a closed market, market orders are refused unless the account queues them (IBKR does). *Allow outside regular trading hours (IBKR)* lets limit orders fill pre- and post-market.

### Live trading

*Live* is offered only when the execution engine enables it for the account. To arm the account:

1. Choose *Live* in the ticket.
2. Confirm it is real money, pick 15 minutes, 1, 4 or 8 hours, and enter your authenticator code.
3. The engine checks the code and caps arming at the operator's limit (8 h by default, never over 24 h).

A *Live armed* badge shows the end time and *Disarm*. Each live order needs a final real-money confirmation. Expiry or a `LIVE_NOT_ARMED` refusal returns the ticket to Paper. Amending needs arming; closing, cancelling and the kill switch do not. Every grant, refusal and disarm is audited.

Nothing in the browser enables live trading. The engine checks every order against all gates: LIVE enabled on the deployment, a verified account, arming (strategies: a consented automatic deployment), a valid preview, the risk gateway and no kill switch. Operators: [LIVE enablement](OPERATIONS.md#live-enablement), [Brokers](BROKERS.md).

**Rehearsal:** in DEMO, `?demo-live-rehearsal=1` adds an *IBKR live rehearsal (demo)* account that accepts code `123456`; nothing reaches a broker.

### Positions, kill switch, audit

*Close* is reduce-only; *Reverse* is two confirmed steps. In *Risk controls*, a kill switch (one account or all) blocks new opening orders; cancelling and closing are separate options. *Audit* lists every action with a hash-chain check.

## Workspaces and pop-outs

### Workspaces

The row above the top bar has one tab per workspace. Each workspace keeps its own charts (symbol, timeframe, style, indicators), grid layout, sync options and panels. Only the shown workspace's charts load and stream; the others wait until you show them. Drawings belong to the instrument, so every workspace that charts it shows them.

- **New:** *+*, or Ctrl Alt N (Ctrl T in the desktop app). It goes at the end of the row with one chart of the shown symbol and timeframe.
- **Show:** click a tab; Alt 1–9 for the first nine; Alt ⇧ PgDn / PgUp (Ctrl Tab / Ctrl ⇧ Tab in the desktop app) for the next and previous, round the row.
- **Rename:** double-click the tab, press F2 on it, or *Rename* in its menu (right-click). Enter keeps the name (up to 40 characters), Esc cancels.
- **Reorder:** drag a tab to its new place.
- **Duplicate:** *Duplicate* in the tab's menu puts a copy right after it.
- **Close:** the tab's ×, a middle click, Delete on the focused tab, or Ctrl Alt X (Ctrl W in the desktop app). The last workspace stays. *Close others* in the menu keeps one.
- **Reopen:** Ctrl Alt ⇧ T (Ctrl ⇧ T in the desktop app) or *Reopen closed workspace* in the menu brings the last closed one back where it was, up to ten.
- Pop-out windows belong to the shown workspace: showing another one brings them back first.
- Workspaces are saved in this browser and, with a market engine, for your account, so they follow you to other browsers and the desktop app. A set saved on another device since you last opened the Terminal replaces this browser's. Without a market engine (DEMO) they stay in this browser.

### Layout and files

- **Layout:** one chart, two side by side or stacked, four or eight; *Sync* crosshair, instrument, timeframe and viewport. A synced crosshair shows the price line only on charts of the same instrument; other charts show the time.
- The workspace autosaves (see [Workspaces](#workspaces)). ⌘K → *Export workspace as JSON* saves layout, chart settings and every instrument's drawings; *Import a workspace from a JSON file* (≤2 MB) replaces the layout and the drawings of instruments in the file. *Copy workspace share link* carries no drawings or account data.
- **Chart templates** save style, scale, volume, studies and session breaks, never the instrument.
- **Pop-outs:** the window button opens a chart or the Market, Watchlist, Screener or Alerts panel in another window, which stays in sync with the main one. Closing it or *Bring back* docks it, as does a window that stops responding. Pop-outs survive a reload; after a browser restart, *Restore pop-outs* reopens them (one per click unless pop-ups are allowed) or *Keep here* docks them. Every window keeps the trading guards (Paper by default, no orders from replay).

## Keyboard shortcuts

⌘ is Ctrl on Windows and Linux.

**Settings:** the keyboard button in the top bar (or ⌘K → *Keyboard shortcuts*) lists all 76 configurable actions by category with their keys. *Change*, then press the new keys: Esc cancels, Delete leaves the action without a key. A warning names any other action on the same keys (the one you set runs). *Reset* restores one default, *Reset all* every one. Changes save at once in this browser and survive updates. Browsers keep some keys (⌘T, ⌘W, ⌘Tab, …); in a browser the Terminal uses the alternative shown in the list, and the desktop app keeps the original keys. Shortcuts never fire while you type in a field, an input method is composing, or a dialog has focus.

Default keys (the settings list all of them):

| Keys | Action |
|---|---|
| ⌘K | Command palette |
| ⌘Z; ⌘Y or ⇧⌘Z | Undo; redo |
| Delete, Backspace | Delete the selected drawings |
| Esc | Cancel a drawing or clear the selection |
| Alt T / H / F, Alt ⇧ R | Trendline / horizontal line / Fib / rectangle |
| Alt ⇧ Q | Price range |
| Alt ⇧ E / M / Z | Eraser / measure / zoom in |
| Alt A | Create a price alert at the pointer's price (the last price when the pointer is off the chart) |
| ⇧ F | Full screen |
| Alt U | Automatic price scale on or off |
| Alt Enter | Maximize the active chart, or show all charts again |
| Ctrl Alt N / Ctrl Alt X / Ctrl Alt ⇧ T | New / close / reopen workspace (Ctrl T / Ctrl W / Ctrl ⇧ T in the desktop app) |
| Alt 1–9; Alt ⇧ PgDn / PgUp | Show workspace 1–9; next / previous workspace |
| Alt M | Market overview (Esc zooms out, then closes it) |
| Alt R / Alt S | Fit all bars / screenshot |
| Alt L / Alt P | Log / percent price scale |
| Alt PgDn / Alt PgUp | Next / previous chart layout |
| Alt ← → ↑ ↓ | Focus the chart in that direction |
| ⌘ Alt H | Hide or show all drawings |
| Alt W | Add the chart's symbol to the watchlist |
| Alt ⇧ 1 / 2 / 4 / 8 | One / two side by side / four / eight charts (fixed; Alt 1–9 are the workspaces, as in TradingView) |
| Alt B / Alt N | Buy / sell ticket (fixed) |
| Alt 0 / Alt K | Fit all bars / replay (fixed) |

On the chart (fixed keys, when no field, menu or dialog has focus):

| Keys | Action |
|---|---|
| A number (`1`, `15`, `4` then `h`, `1` then `D`) | Opens *Change interval* with it; keep typing (`15`, `4h`, `D`, `W`, `1M`) and press Enter |
| `/` | Indicators |
| ← → | Step one bar back or forward |
| ⇧ drag | Measure |

In the script editor's code (fixed keys, from the keymap's editor contexts; global shortcuts do not fire there):

| Keys | Action |
|---|---|
| ⌘S | Save a new version of the script |
| Ctrl+Space | Show completions |
| Escape | Close completions |
| ⌘Enter | Save if changed, run on the chart's closed bars and update the script's study on the chart |
| ⌘/ | Comment or uncomment the selected lines |
| Tab / ⇧Tab | Indent / outdent |
| ⌘B | Show or hide the outline |
| ⌘W | Close the script tab (desktop app; browsers keep ⌘W) |

## Troubleshooting

| Message | What to do |
|---|---|
| *Candles didn’t load* / *GET /v1/candles timed out* | Reads stop after 30 seconds. Check the market engine connection and select **Retry candles**. Switching tabs, symbols, timeframes, or feed modes cancels obsolete chart reads. |
| *Connecting* | WebSocket opening attempts retry after 10 seconds. Check the market engine URL and connection. For stocks, check the market status badge: closed sessions have no new regular-session prices, but historical candles should still load. |
| *Venue … is not enabled* | Pick another venue or ask the operator |
| *No API key*, *Trading is not connected* | Ask the operator |
| *Price is too far from the mark* | Prices must be within the account's band (default 10%) |
| *The preview expired* | *Preview again* |
| *Live trading is not enabled for this account* | Approval, venue permissions or consent missing; ask the operator |
