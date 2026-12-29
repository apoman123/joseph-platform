# Pine scripts

Joseph runs Pine Script® v5 and v6 next to its Python scripts. A Pine script
is a tenant script version whose `language` is `pine`; it is saved, versioned,
validated, run, batched, streamed, scanned and alerted on through the same
`/v1/scripts` API and MCP tools as a Python script. Both Market services (the
Python one and the Rust one) run it on the same native Rust engine,
[`crates/pine`](../../crates/pine/README.md), and give byte-identical results.

Pine Script® and TradingView® are trademarks of TradingView, Inc. Joseph's
engine is an independent implementation written from the public reference
manual.

## Contents

- [Saving a Pine script](#saving-a-pine-script)
- [Roles](#roles)
- [Validation and diagnostics](#validation-and-diagnostics)
- [Inputs](#inputs)
- [Running](#running)
- [Other symbols and timeframes: `request.*`](#other-symbols-and-timeframes-request)
- [Libraries](#libraries)
- [Outputs](#outputs)
- [Alerts and alert jobs](#alerts-and-alert-jobs)
- [Filters and screeners](#filters-and-screeners)
- [Strategies](#strategies)
- [Limits](#limits)
- [Why Pine needs no Docker sandbox](#why-pine-needs-no-docker-sandbox)
- [What is not supported yet](#what-is-not-supported-yet)
- [MCP](#mcp)
- [In the Terminal](#in-the-terminal)

## Saving a Pine script

```http
POST /v1/scripts
{
  "script_id": "bands",
  "kind": "indicator",
  "name": "Bands",
  "language": "pine",
  "source": "//@version=6\nindicator(\"Bands\", overlay=true)\nlength = input.int(20, \"Length\", minval=1)\nbasis = ta.sma(close, length)\nplot(basis, \"Basis\")\n"
}
```

- `source` is the Pine text, at most 64 KiB. `//@version=` selects v5 or v6
  (v5 when absent).
- On every save the compiler reads the declarations, and they replace what
  the request said: `name` becomes the declaration's title, `overlay`,
  `short_title`, `inputs` and `defaults` come from the source, and `pine`
  holds the rest (version, format, requests, imports, alert conditions, plot
  titles, drawing limits and a strategy's properties). Default values you send
  for declared inputs are kept.
- Python-only fields are refused for Pine: `modules`, `module`, `requests` and
  `periods`. `libraries` pins import paths (see [Libraries](#libraries)).
- Versions are immutable and edits use `expected_version`, as for Python. The
  `language` column of `python_script_versions` records each version's
  language (migration `0004_script_language`).
- Python versions leave `language` out of their JSON; it defaults to `python`.
- `POST /v1/scripts/import` takes `.pine` files next to `.py` ones as a JSON
  body — `{"files": [{"path": "My_RSI.pine", "source": "<the Pine text>"}]}` —
  not a multipart upload. Each
  `.pine` file becomes a Pine script whose role comes from its declaration
  (`study()` is an indicator) and whose script id is its file stem as a slug
  (`My_RSI.pine` is `my-rsi`), or, for a library, its `library()` title, so
  `import me/<title>/<version>` finds it. Libraries are saved first, and an
  unchanged file reports `unchanged`. Pine files need no Docker runtime.

## Roles

Joseph's role (`kind`) must fit the declaration statement:

| Declaration | Joseph roles |
|---|---|
| `indicator()` | `indicator`, `filter`, `alert` |
| `strategy()` | `strategy`, `alert` |
| `library()` | `library` |

A mismatch is a validation error at the declaration's line.

## Validation and diagnostics

`POST /v1/scripts/validate` compiles without running anything. A valid script
answers `ScriptValidation`:

```json
{"valid": true, "kind": "indicator", "executed": false, "language": "pine",
 "declaration": {"kind": "indicator", "version": 6, "title": "Bands", "...": "..."},
 "inputs": {"length": {"default": 20, "title": "Length", "minimum": 1.0, "step": 1.0,
                        "type": "int", "confirm": false, "display": ["status_line", "data_window"],
                        "active_rule": false}}}
```

An invalid one is HTTP 422 `VALIDATION_FAILED` with `diagnostics`, the same
shape the editor reads for Python: `severity`, `message`, 1-based `line` and
`column`, and `code` (TradingView's code such as `CE10101` when the type
checker has one, else `PineCompileError` or `PineDeclaration`). Every type
checker error is listed, then the compiler's warnings; a valid script's
warnings come back in `ScriptValidation.diagnostics`. Runtime errors
come back the same way from a run, with `code` `PineRuntimeError` and the
run's `log.*` lines as the error's `console`.

## Inputs

Every Pine input function becomes a typed `InputSpec` the settings dialog can
render. Its `type` names the control:

| Pine | `type` | `default` | Also |
|---|---|---|---|
| `input.int` | `int` | integer | `minimum`, `maximum`, `step`; `options` as numbers |
| `input.float` | `float` | number | as `int` |
| `input.bool` | `bool` | boolean | |
| `input.string` | `string` | text | `options` |
| `input.color` | `color` | `#RRGGBBAA` | |
| `input.source` | `source` | `close` | `options`: the eight bar sources |
| `input.symbol` | `symbol` | instrument id or ticker | |
| `input.timeframe` | `timeframe` | Pine interval text (`60`, `1D`) | `options` |
| `input.session` | `session` | `0930-1600` | `options` |
| `input.time` | `time` | epoch milliseconds | |
| `input.price` | `price` | number | |
| `input.text_area` | `text_area` | text | |
| `input.enum` | `enum` | the member's title | `options`: member titles |

Each also carries `title`, `group`, `inline` (inputs sharing it share a row),
`tooltip`, `confirm`, `display` (where its value shows: `status_line`,
`data_window`) and `active_rule` (an `active=` argument; only its marker is
declared — in no engine is the rule evaluated at run time yet). Input ids are
the slugged titles, unique per script. Run `inputs` use those ids; unknown ids
are ignored and values are clamped to their bounds.

Python's `joseph_script.Input(kind=...)` and the Rust SDK's
`Input::new(...).kind(...)` declare the same typed controls and dialog
parameters; the language-matrix test in `crates/script-runner/tests/`
checks that all three languages declare the same input surface.

## Running

`POST /v1/scripts/{id}/run`, `/run-batch` and `/run-batch/stream` run Pine
versions like any other script. The chart bars are the closed bars the
request selects, plus the forming bar when `include_open` is set (indicators
only); the forming bar is stepped on a copy, so `var` rolls back and `varip`
carries, as in Pine.

- `syminfo.*` comes from the instrument catalogue: `tickerid` is the Joseph
  instrument id (`mock:perp:BTCUSD`), so `syminfo.prefix` is the venue and
  `syminfo.ticker` the venue's market id; `description` the name,
  `mintick` the tick size, `currency` the quote, `basecurrency` the base,
  `type` from the market type (`stock`, `fund`, `bond`, `futures`, `forex`,
  `crypto`), `mincontract` the lot size, `pointvalue` the contract
  multiplier, and `timezone` and `country` from the exchange calendar.
- Sessions and `time()` with a session use the exchange calendars of
  `joseph-market-core` (XNYS, XTAI, XNSE, USBOND); crypto trades around the
  clock.
- Currency conversion: Joseph has no currency-rate source of its own, so a
  currency converts only to itself unless a strategy run carries the pair's
  `currency_rates` reaching its first bar — without one the run is refused
  before the engine. `request.currency_rate` across currencies reads the
  run's rates and otherwise stops with the engine's "no rate" error; it
  reads `na` only with `ignore_invalid_currency`.

## Other symbols and timeframes: `request.*`

`request.security` and `request.security_lower_tf` read other symbols and
timeframes:

- **Symbols.** A canonical Joseph id (`binance:spot:ETHUSDT`) stands for
  itself; `VENUE:TICKER` takes the chart's market type at that venue
  (`BINANCE:ETHUSDT` on a perpetual chart is `binance:perp:ETHUSDT`); a bare
  ticker takes the chart's venue and market type. Anything else reads `na`.
- **Timeframes.** Pine intervals map onto Joseph's resolutions (`60` is
  `1h`, `D` is `1d`, `15S` is `15s`); an interval Joseph does not serve
  (`7`, `2D`) reads `na`.
- **Loading.** Before a run the service compiles the script for the chart
  and loads every request whose symbol and timeframe are constants: the
  newest 5,000 closed bars ending at the chart's last bar. After the run it
  loads the series the script asked for with dynamic arguments
  (`Instance::wanted`) and runs once more. The chart's own symbol at the
  same or a higher timeframe is built from the chart's bars.
- Each result's `pine.requests` lists the constant requests and whether each
  was loaded.

## Libraries

A Pine library is a version saved with `kind: "library"` and a `library()`
declaration. Another Pine script imports it as `import publisher/name/version
as alias`. Joseph resolves the path within the importing script's tenant:

1. The engine's bundled TradingView libraries (`TradingView/ta/9`,
   `TradingView/RelativeValue/3`) resolve in the engine.
2. A pin in the importer's `libraries` keyed by the import path names the
   script and version: `"libraries": {"alice/Utils/3": {"script_id": "utils",
   "version": 3}}`.
3. Otherwise the path's name, lowercased with `_` and spaces as `-`, is the
   script id and the path's version the version: `import me/band_math/2`
   reads the tenant's `band-math` version 2. Joseph has no public library
   namespace, so the publisher is not checked.

Libraries import other libraries the same way, up to 64 versions, 1 MB of
source and 16 levels. A path that resolves to no saved Pine library is a
compile error at its `import` line; a path naming a script that is not a Pine
library is refused. Only `export`ed functions, methods, types and enums are
visible to the importer. Running a library alone is refused.

## Outputs

A Pine run fills Joseph's `ScriptResult`; every output is typed in the
contract (`python-scripts.schema.json`, `PlotStyleSpec`, `VisualData`,
`PineResult`):

| Pine | Result |
|---|---|
| `plot()` (all 11 styles) | a `plots` series; per-bar `color` where it differs from the first colour, `hidden` where it is `na`; `plot_styles[name]` with `style`, `pine_style`, `width`, `line_style`, `offset`, `display_flags` (`pane`, `status_line`, `data_window`, `price_scale`), `palette`, `trackprice`, `histbase`, `join`, `show_last`, `editable`, `format`, `precision`, `force_overlay` |
| `plotshape`, `plotchar`, `plotarrow` | a Data Window series with `plot_styles.shape` / `arrow`, and `bar_visuals` of kind `shape` on bars where it shows (shape, location, size, text, text colour, character, arrow heights) |
| `plotcandle`, `plotbar` | four Data Window series (`role` open, high, low, close) and `bar_visuals` of kind `candle` or `bar` with wick and border colours |
| `bgcolor`, `barcolor` | `bar_visuals` of kind `bgcolor` and `barcolor` |
| `hline` | a `hline` visual (`hline:<n>`) with price, colour, style, width |
| `fill` | a `fill` visual between plot names or hline ids, with per-bar `colors` when they change, a `gradient`, `fill_gaps` and `show_last` |
| `label`, `line`, `box`, `table`, `polyline`, `linefill` | visuals of those kinds with every Pine property (styles, text colours, sizes, alignment, tooltips, fonts, formatting, extend, borders, table cells and merges, curved polylines, `xloc`, `force_overlay`) |
| `alert()`, `alertcondition()`, order fills | `alerts` on confirmed bars with `source` and `freq` |
| `alertcondition()` declarations | `pine.alertconditions` (title and message template) |
| `log.*` | `pine.logs` (time, bar index, level, line, message) |
| runtime errors | a 422 error with a `PineRuntimeError` diagnostic and the logs as its console |
| `strategy.*` | `strategy` (the Strategy Report contract, the same for every strategy; `pine.strategy` carries the same value for older clients), `fills`, `trades`, `orders`, `position_size`, `equity_curve` and `metrics` |

Status-line and Data Window values are the series' values on the hovered bar,
shown where `display_flags` says.

**On the chart.** The Terminal paints every key above (see the
[user manual](../USER_MANUAL.md#pine-studies-on-the-chart)). It draws a
`plot()` by `pine_style` (the legacy `style` only for Python series, or when
the user picks a plot type in the Style tab), each bar in its own `color`
and not at all where `hidden`; `offset` and `show_last` count bars of the
result, and offsets and drawings past the last bar step on by one bar's
width. `bgcolor` bands paint below the price series; within a study the
order is `barcolor`, fills, levels, plots, candles and shapes, then
linefills, boxes, polylines, lines, labels and tables. A pane study's
outputs with `force_overlay` go to the price pane; its `abovebar` and
`belowbar` shapes sit at the top and bottom of its own pane. The legend and the Data
Window read a series' value at the hovered bar minus its `offset`, in its
`format` and `precision` (the study's Precision setting wins). Label and
table cell `tooltip`s show on hover on the price pane. `pine.logs` and a
run's `PineRuntimeError` fill the Pine Logs panel; the error also shows on
the study's legend. Bar-index coordinates of drawings become
times; an index past the last bar steps on by the chart's bar length. A
result keeps at most 64 series, 500 drawings and 16,000 per-bar visuals; the
oldest beyond a limit are left out and `pine.notes` says so.

## Alerts and alert jobs

Alert jobs (`/v1/script-alerts`) work with Pine versions of the indicator,
strategy and alert roles. Each confirmed-bar event becomes a `CUSTOM_ALERT`
signal through the notification outbox, exactly as for Python:

- a triggered `alertcondition()` is an event named by its title, with its
  message and the `{{ticker}}`, `{{close}}`, `{{plot_0}}`… placeholders
  filled in;
- an `alert()` call is an event named `alert` with its message and its own
  frequency in `freq` (`once_per_bar`, `once_per_bar_close` or `all`, from
  `alert.freq_*`); other events have no `freq` and follow the alert job's
  frequency;
- a strategy's order fill is an event named `order fill` with its
  `alert_message`.

Live alert jobs judge an `alert()` event by its own `freq` (see
[Alerts](ALERTS.md#a-scripts-own-frequency-pine-alert)), and keep Pine
events of the forming bar as they keep a Python alert script's; there
`runtime.calculation.mode` reads `"alert"`. Other runs deliver events of
closed bars only. One event per name and bar is kept.

## Filters and screeners

A Pine script saved with `kind: "filter"` is an `indicator()` used by scans
(`/v1/scripts/{id}/scan`, `/v1/script-scans`). It runs once per symbol on the
scan's history bars (`history_bars` must be at least 1) and **matches when its
first `alertcondition()` fires on the last bar**, or, without one, **when its
first `plot()` is neither `na` nor zero on the last bar**. A symbol without
history is reported unavailable; a script error on one symbol is that
symbol's error.

**Pine Screener.** A screen (`POST /v1/screens`, see the
[Screener](../SCREENER.md)) reads any saved Pine indicator as value
columns, each with its own inputs and timeframe. Its Pine Screener
outputs are the plots whose `display` includes `display.pine_screener`
(the default `display.all` does; `display.all - display.pine_screener`
leaves a plot out) and its `alertcondition()`s.
`GET /v1/screener/outputs?script_id=<id>` lists them (`screener_plots`,
`alertconditions`, and every value plot under `plots`); a column reads a
plot by name (`plot`) or an alert condition as 1 on bars where it fired
(`alertcondition`), and filters compare or cross them:

```pine
//@version=6
indicator("RSI screen")
r = ta.rsi(close, input.int(14, "Length", minval=1))
plot(r, "RSI")
plot(ta.sma(r, 5), "RSI MA", display = display.data_window + display.pine_screener)
alertcondition(ta.crossover(r, 50), "RSI up", "RSI crossed above 50")
```

A screen runs the study on the forming bar too, and its alert conditions
there count; a filter's `closed: true` leaves that bar out.

## Strategies

Pine strategies run through the same compile and run path. The engine's
broker emulator (`joseph-backtest`) fills orders as TradingView does. Python
and Rust strategies run on the same emulator
([Strategies](STRATEGIES.md)), so a Pine strategy and an SDK strategy that
place the same orders get the same fills and the same Report. The order-level
arguments (`when`, `alert_message`, `disable_alert`, `alert_profit`,
`alert_loss`, `alert_trailing`) behave alike in all three languages, and the
`//@strategy_alert_message` annotation sets the message template every fill
renders ([Order alerts](STRATEGIES.md#order-alerts)). The result
carries the Strategy Report contract in `strategy` (every tab, the List of
trades, the broker's fills and the waiting orders; `pine.strategy` holds the
same value for clients written before SDK strategies had a Report), and the
fields every strategy result has: `fills`, `trades`, `orders`,
`position_size`, `equity_curve` and the headline numbers in `metrics`. The
engine's broker is trusted host code, so the host does not replay a Pine
run as it does an SDK strategy's. `use_bar_magnifier` loads its
lower-timeframe bars through the second pass.

**Properties.** A strategy's properties come from its `strategy()`
declaration. A run (`ScriptRun`, and every study of a batch) may replace any
of them with `strategy_properties`, as the Strategy Tester's Properties tab
does: `{"initial_capital": 5000, "commission_type": "percent",
"commission_value": 0.1, "slippage": 2, "default_qty_type": "fixed",
"default_qty_value": 1, "pyramiding": 0}` and the other `strategy()`
arguments by name. SDK strategies take the same `strategy_properties`. The
older run fields `initial_equity`, `commission_bps` and `slippage_bps` apply
to SDK strategies only, not to Pine.

**In the Terminal.** A Pine strategy added to the chart drives the
Strategy Report panel, its equity chart and its execution marks, and the
Strategy Properties dialog reruns it with `strategy_properties` saved with
the study; see [Strategies](STRATEGIES.md#the-strategy-report-panel). The report's
JSON is the `StrategyReportOutput` contract
(`joseph-terminal/packages/contracts/schemas/strategy-report.schema.json`),
which `crates/pine-host/tests/report_contract.rs` checks the engine against.

**Activations.** Strategy activations (`/v1/strategy-activations`, PAPER,
SHADOW and ALERT_ONLY) run Pine strategy versions on newly closed bars like
Python ones. The market orders a Pine strategy leaves waiting after the
last closed bar become the result's pending `orders` (`strategy.entry` and
`strategy.order` give `long` or `short`, `strategy.close` gives `close`, with
the order's comment), and `position_size` is the position from the Report's
fills; the activation turns them into `ENTRY_CONFIRMED` and
`POSITION_EXITED` signals and forwards entries as today. Limit and stop
orders and `strategy.exit` brackets stay in the Report: activations forward
market orders only.

## Limits

| Limit | Value |
|---|---|
| Source | 64 KiB |
| Loop iterations per bar | 5,000,000 |
| Time per bar | 500 ms |
| Wall-clock time per run | 10 s |
| History of a series with a dynamic offset | 5,000 bars (or `max_bars_back`) |
| `log.*` entries kept | 500 |
| Drawings | the script's `max_*_count` (default 50 each, at most 500; polylines at most 100) |
| Library graph | 64 versions, 1 MB, 16 levels |
| Bars of a requested series | 5,000 |

Loop iterations and time are counted per computed bar. A `request.*` context
catching up on bars that ended before the chart bar being run computes each
of them under its own count, so a deep requested series does not fail the
chart bar that first meets it; a runaway loop still fails the bar it runs
on.

## Why Pine needs no Docker sandbox

Tenant Python runs only in single-use Docker containers because Python can do
anything its process can. Pine cannot: the language has no file, network or
process access, and Joseph's engine is a memory-safe Rust interpreter with no
I/O of its own (data reaches it only through the host interface the service
fills before the run). Its resource use is bounded inside the engine: loop
iterations and time per bar, history buffers, collection and drawing counts
(with garbage collection between bars), parser nesting depth, and a
wall-clock timeout the engine checks before every bar. So a Pine run happens
in the Market service process, on a blocking thread pool (Python
`asyncio.to_thread` with the GIL released; Rust `spawn_blocking`), with a
64 MiB stack for deeply nested scripts.

## `request.financial`

`request.financial(symbol, financial_id, period, gaps?, ignore_invalid_symbol?, currency?)`
reads fiscal-period history for US (Nasdaq/NYSE) symbols. The registry
in `crates/pine/src/financial.rs` lists the supported ids — income
statement, balance sheet and cash flow line items plus per-share
measures and derived margins/free cash flow (64 ids, periods `FQ`, `FY`
and `TTM`) — and an unknown id or a period the id does not accept is a
compile diagnostic. Values are point-in-time: a period becomes visible
only at its publication time (Yahoo `maxAge`, falling back to period
end plus 90 days), so a bar never sees an unpublished period; before
the first period and on feed gaps the value is `na`. `TTM` sums the
last four quarters for flow statements and takes the latest quarter
for balance-sheet statements. Data is delayed Yahoo `quoteSummary`
statement history (`JOSEPH_YAHOO_ENABLED`); without the switch runs
read `na`. Taiwan (MOPS) support is a later phase.

## What is not supported yet

- Label and table tooltips show on hover only on the price pane, not in a
  study's own pane. `text_wrap` wraps box text only; `explicit_plot_zorder`
  is not applied (declaration order is the z-order).
- A run that stops with a runtime error returns no logs in a batched run,
  so the Pine Logs panel shows the error but not the `log.*` lines before
  it (a single `/run` returns them as the error's `console`).
- `request.economic`, `request.dividends`, `request.splits`,
  `request.earnings`, `request.quandl`, `request.seed` and
  `request.footprint`; a currency-rate source of its own (cross-currency
  conversion runs only at a strategy's `currency_rates` feed).
- Limit, stop and bracket orders from Pine strategies in activations (they
  stay in the Report), and AUTO_LIVE for any script.

## MCP

Both MCP servers derive their tools from the same API, so
`market_post_scripts`, `market_post_scripts_validate`,
`market_post_scripts_script_id_run` and the batch, scan and alert-job tools
take Pine scripts with `language: "pine"`, with identical schemas. The
`joseph://scripts/sdk` resource summarizes the Pine rules above.

## In the Terminal

The Terminal's script editor writes, checks, saves, imports and configures
Pine scripts ([user manual](../USER_MANUAL.md#script-editor)):

- **Language mode.** v6 highlighting (keywords, types and qualifiers,
  annotations, built-in namespaces, functions, variables and constants, the
  script's own types), block indentation, `//` comments and bracket
  closing. Completion, signature help and hover docs cover every built-in
  of the v6 reference and the script's own functions, variables, types,
  enum members and fields. The built-in data is
  `joseph-terminal/apps/web/src/shell/editor/pine-builtins.json`, generated
  from the engine's signature table (`crates/pine/src/check/v6.sigs`) by
  `node joseph-terminal/apps/web/scripts/pine-builtins.mjs`; run it after
  changing the table (`--check` fails when the file is stale, and a unit
  test runs it).
- **Diagnostics as you type.** About half a second after typing stops the
  editor sends the tab to `POST /v1/scripts/validate` with
  `language: "pine"` and marks the answer: a 422's `diagnostics`, or a
  valid script's warnings in `ScriptValidation.diagnostics`, each with its
  line, column and code. The declaration's title and overlay fill the
  tab's name and overlay.
- **Saving.** A Pine tab saves with `language: "pine"`, its role, source,
  library pins (`libraries`, by import path) and the default values of
  its inputs; it never sends `requests`, `modules` or `periods`. Version
  history works as for Python. Runs send no `initial_equity`,
  `commission_bps` or `slippage_bps`.
- **Templates.** New Pine scripts start from generic templates for the
  indicator, strategy, library, filter and alert roles.
- **Import.** `.pine` files go to `POST /v1/scripts/import` from the
  editor's *Import .pine* button or a drop on the editor, and from the
  indicator picker's *Import* with `.py` files. Before sending, the
  Terminal previews each file with the service's rules (role from the
  declaration, id from the file stem or a library's title): it sends
  libraries first, leaves out a second file for the same script id, and
  asks before a file adds a version to one of the user's scripts. Python
  files are left out when the isolated runtime is off; Pine files need
  none.
- **Inputs.** The study settings dialog renders every `InputSpec` type
  with its own control, `inline` rows, tooltips and `confirm` (adding a
  study whose script has a `confirm` input opens its settings); changed
  values rerun the study.
- **DEMO mode** keeps Pine scripts in memory for the session
  (`DemoOwnedScripts`). Its validation is a stand-in from the signature
  table (`editor/pine-check.ts`): unknown functions and named arguments,
  a missing or mismatched declaration, and the declaration and inputs read
  as the engine reads them. It does not type-check or run scripts.
