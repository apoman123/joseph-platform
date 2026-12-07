# Pine Script v6 built-ins: OpenTern coverage

Study step 02 of porting OpenTern's Pine engine into Joseph. This inventory compares every built-in in TradingView's Pine Script v6 reference with what OpenTern implements. Use it as the acceptance checklist for the port.

- OpenTern source: `the OpenTern checkout` at commit `3b1e4d7c026f587837fbf769f6d52d188d778bd6` (https://github.com/ahaan-shah/opentern). Code was read only, never built or run.
- Reference snapshot: 2026-12-07.
- Locations are relative to the OpenTern repository root. `crates/pine/src/natives/*.rs` lines point at the `d("name", …)` definition. A `(prefix)` location means the constant is accepted by the prefix rule in `constant()` (compile.rs:1192): it compiles to its own name as a string, and the consumer reads it.

## How the reference list was obtained

The reference page (https://www.tradingview.com/pine-script-reference/v6/, and the tw. mirror) is a JavaScript app; its HTML holds no built-in names. The data behind it was traced and downloaded with `curl`, then parsed without running any JavaScript:

1. The page HTML loads `static/bundles/pine_script_reference.c6d31a12d95501e7f697.js` (the same bundle on www. and tw.).
2. That bundle calls `loadReference(version)`, which calls `getReference()` (webpack module 251375, in a shared bundle the page also loads). For `PineLanguage.V6`, it lazy-loads webpack chunk 11967 (module 211967).
3. The chunk map in `runtime.e6308d8ab6cba1566b23.js` gives its file: https://static.tradingview.com/static/bundles/11967.f052e1615089996eccf6.js (1.4 MB). It is the reference data: one object literal with the sections `keywords`, `operators`, `variables`, `constants`, `types`, `annotations`, `functions`, `methods`. Each item has its name, arguments (name, type, required), syntax lines and return types. Descriptions are translation-key calls.
4. A small Python parser for object literals read the chunk into JSON. Calls such as `a.t(…)` were kept as opaque strings.

Contents of the snapshot:

| Section | Entries | Unique names |
|---|---|---|
| functions | 719 | 475 |
| methods | 251 | 213 |
| variables | 163 | 163 |
| constants | 243 | 243 |
| types | 20 | 20 |
| keywords | 23 | 23 |
| operators | 23 | 21 |
| annotations | 10 | 10 |

Completeness: this is the exact data set the reference page renders, so it is complete for the reference as published on 2026-12-07. Function entries are overloads; the tables below list each name once per kind (a name such as `year` or `ta.tr` is both a function and a variable and appears twice). `array.new<type>`, `map.new<type,type>` and `matrix.new<type>` are listed as `array.new`, `map.new`, `matrix.new`. The reference has no separate entries for user-defined type features (`UDT.new()`, `UDT.copy()`, field access); they are covered by the `type` keyword. The reference does not list deprecated v4/v5 forms, so OpenTern's extra compatibility (see "Not in the reference") is outside the counts. The "Built-ins" docs page (https://www.tradingview.com/pine-script-docs/language/built-ins/) only summarises these namespaces and was not needed. Parameter lists were compared mechanically against OpenTern's parameter arrays; a name OpenTern lacks is a compile error when passed by name (`args.rs` `bind`), unless it is in `IGNORED_ARGS` (compile.rs:1077).

## Status legend

- **implemented**: present, with the reference's parameters and behaviour (minor notes may apply).
- **partial**: present but with a missing parameter, ignored parameters, a fixed or approximate value, or a stub. Notes starting with "Stub" mark entries that compile but always return `na`, `""` or a constant.
- **missing**: not defined; a script using it fails to compile.

## Summary

### Counts per namespace

| Namespace | Implemented | Partial | Missing | Total |
|---|---|---|---|---|
| Built-in variables, casts and `na` (no namespace) | 20 | 2 | 0 | 22 |
| ta | 69 | 0 | 0 | 69 |
| math | 28 | 0 | 0 | 28 |
| str | 17 | 1 | 0 | 18 |
| array | 50 | 5 | 0 | 55 |
| map | 11 | 0 | 0 | 11 |
| matrix | 48 | 1 | 0 | 49 |
| color | 25 | 0 | 0 | 25 |
| input | 14 | 0 | 0 | 14 |
| request | 0 | 3 | 8 | 11 |
| strategy | 88 | 8 | 0 | 96 |
| syminfo | 15 | 27 | 0 | 42 |
| timeframe | 13 | 1 | 0 | 14 |
| session | 5 | 4 | 0 | 9 |
| barstate | 6 | 1 | 0 | 7 |
| chart | 5 | 11 | 0 | 16 |
| line | 28 | 1 | 0 | 29 |
| label | 41 | 3 | 0 | 44 |
| box | 27 | 4 | 0 | 31 |
| table | 20 | 4 | 0 | 24 |
| polyline | 2 | 1 | 0 | 3 |
| linefill | 7 | 0 | 0 | 7 |
| ticker | 2 | 3 | 4 | 9 |
| Time functions and variables | 20 | 2 | 0 | 22 |
| dayofweek | 9 | 0 | 0 | 9 |
| alert / alertcondition | 1 | 4 | 0 | 5 |
| log | 3 | 0 | 0 | 3 |
| runtime | 1 | 0 | 3 | 4 |
| Plot outputs (plot*, hline, fill, bgcolor, barcolor, plot.*, hline.*) | 27 | 0 | 0 | 27 |
| Declarations (indicator, strategy, library) | 1 | 2 | 0 | 3 |
| display | 6 | 1 | 0 | 7 |
| location | 5 | 0 | 0 | 5 |
| shape | 12 | 0 | 0 | 12 |
| size | 6 | 0 | 0 | 6 |
| position | 9 | 0 | 0 | 9 |
| text | 5 | 5 | 0 | 10 |
| font | 0 | 2 | 0 | 2 |
| xloc | 2 | 0 | 0 | 2 |
| yloc | 3 | 0 | 0 | 3 |
| extend | 4 | 0 | 0 | 4 |
| order | 2 | 0 | 0 | 2 |
| currency | 0 | 56 | 0 | 56 |
| scale | 0 | 3 | 0 | 3 |
| format | 5 | 0 | 0 | 5 |
| adjustment | 0 | 3 | 0 | 3 |
| backadjustment | 0 | 3 | 0 | 3 |
| settlement_as_close | 0 | 3 | 0 | 3 |
| dividends | 0 | 5 | 0 | 5 |
| splits | 0 | 2 | 0 | 2 |
| earnings | 0 | 7 | 0 | 7 |
| barmerge | 4 | 0 | 0 | 4 |
| footprint / volume_row / aggressor | 0 | 0 | 20 | 20 |
| Boolean literals (true, false) | 2 | 0 | 0 | 2 |
| Types | 15 | 3 | 2 | 20 |
| **All built-ins (functions, variables, constants, types)** | **683** | **181** | **37** | **901** |
| Language: Keywords | 22 | 0 | 1 | 23 |
| Language: Operators | 23 | 0 | 0 | 23 |
| Language: Annotations | 1 | 8 | 1 | 10 |
| **Language total** | **46** | **8** | **2** | **56** |

By kind (built-ins only):

| Kind | Implemented | Partial | Missing | Total |
|---|---|---|---|---|
| constant | 151 | 88 | 4 | 243 |
| function | 408 | 38 | 29 | 475 |
| type | 15 | 3 | 2 | 20 |
| variable | 109 | 52 | 2 | 163 |

Methods (213 names) are listed separately below; they reuse the function implementations, so their status follows the function. 17 are missing (footprint, volume_row) and `chart.point.copy` as a method is unverified.

Of the 181 partial built-ins, 33 are stubs (always `na`/`""`/constant) and 56 are `currency.*` constants that compile but drive no conversion.

### Built-ins that need data or services from the host

| Built-in | Needs | OpenTern host |
|---|---|---|
| `request.security`, `request.security_lower_tf` | Bars of other symbols and other (incl. lower) timeframes, kept updating in realtime | Yes. The engine records `(symbol, timeframe)` it lacks (`PineStudy::wanted`, run.rs:1609) and returns `na`; the app fetches it (`App::request_feeds`, app/src/feeds.rs:138) into the shared `Env::feeds` map, refreshes feeds in use every 60 s, and replays or steps the scripts (`feed_fetched`, feeds.rs:194). The chart symbol on the same or a higher timeframe is built from chart bars (natives/security.rs:342). Gaps: other symbols' `syminfo.*` is not fetched (natives/security.rs:230 clones the chart env); `currency` conversion is not done. |
| `ticker.heikinashi` (in requests) | HA bars | Computed in the engine from the fed bars. |
| `ticker.renko/linebreak/kagi/pointfigure` | Non-standard bar builders | No. |
| `request.currency_rate`, `strategy.convert_to_account/symbol`, `strategy(currency=…)`, `request.security(currency=…)` | FX rates | No: same-currency only; conversions are identity. (OpenTern's paper engine has rates, engine/src/paper.rs:143, but Pine does not use them.) |
| `request.financial` | Fundamentals by financial_id and period | No. |
| `request.dividends`, `request.splits`, `request.earnings`, `dividends.future_*`, `earnings.future_*` | Corporate actions and earnings calendars | No (functions missing, `future_*` stubs return `na`). |
| `request.economic` | Macro series by country | No. |
| `request.quandl` | Nasdaq Data Link series | No. |
| `request.seed` | Pine Seeds (GitHub) data | No. |
| `request.footprint`, `footprint.*`, `volume_row.*`, `aggressor_side` | Intrabar trades with aggressor side, volume-at-price | No. (OpenTern's data crate tracks trade aggressors for its order book, crates/data/src/book/mod.rs:60, which a port could use.) |
| `bid`, `ask` | 1T bid/ask quotes | No (stubs return `na`). |
| `syminfo.*` | Symbol metadata | Partly. `env_of` (app/src/pine_host.rs:112) passes id, description, tick size, currency, asset kind, min qty, timezone. Not passed: point value, session type, volume type, country, sector, industry, ISIN, employees, shareholders, shares outstanding, analyst recommendations and targets, contract expiry, current contract, root. |
| `session.*`, `time(…, session)`, `time_close`, `time_tradingday` | Exchange calendar and session hours | Yes, from `opentern_core::calendar` per market (natives/mod.rs:984). |
| `barstate.isrealtime/isconfirmed/islast`, `varip` | Forming-bar ticks | Yes: the chart recomputes the forming bar on every tick (pine_host.rs:1). |
| `timenow` | Wall clock | System clock. |
| `chart.*` | Chart theme, type and visible range | No: fixed values. |
| `strategy.*` orders, positions and statistics | Order fills | Fills are simulated by `Broker` (crates/engine/src/broker.rs). Routing Pine orders to a live broker was not examined. |
| `alert()`, `alertcondition()` | Alert delivery | Yes: `PineStudy::alerts` → `script_alerts` (app/src/watcher.rs:349) → `Alerts::evaluate` (app/src/alerts.rs:546) → toast, desktop, webhook, Telegram, email. Background alerts compile the script without a chart (`instance_for_file`, pine_host.rs:143). Per-call `freq` ignored; strategy order-fill alerts (`alert_message`, `@strategy_alert_message`) not implemented. |
| `log.*`, `runtime.error` | Log panel | Yes: `PineStudy::logs` shown per script (pine_host.rs:435). |
| `input.*` with `confirm` | Input dialog on add | Yes: Confirm Inputs dialog (pine_host.rs:281). |
| `import` | Library store | Partly: libraries in the user's scripts folder by `library()` title (pine_host.rs:127) and two bundled TradingView libraries (crates/pine/src/libs.rs). No access to published TradingView libraries. |
| `runtime.calculation.mode` | Whether the script runs for the chart or for an alert | No (missing). |

### Missing in OpenTern (new work)

- request: `request.financial`, `request.quandl`, `request.earnings`, `request.dividends`, `request.splits`, `request.economic`, `request.seed`, `request.footprint`
- ticker: `ticker.renko`, `ticker.linebreak`, `ticker.kagi`, `ticker.pointfigure`
- runtime: `runtime.calculation.mode`, `runtime.calculation.mode.chart`, `runtime.calculation.mode.alert`
- footprint / volume_row / aggressor: `footprint.total_volume`, `footprint.buy_volume`, `footprint.sell_volume`, `footprint.delta`, `footprint.poc`, `footprint.vah`, `footprint.val`, `footprint.rows`, `footprint.get_row_by_price`, `volume_row.up_price`, `volume_row.down_price`, `volume_row.total_volume`, `volume_row.buy_volume`, `volume_row.sell_volume`, `volume_row.delta`, `volume_row.has_buy_imbalance`, `volume_row.has_sell_imbalance`, `aggressor_side`, `aggressor.buy`, `aggressor.sell`
- Types: `footprint`, `volume_row`
- Language: `once` keyword; `@strategy_alert_message` annotation.
- Parameters: `sort_field` (array.sort, array.sort_indices, array.binary_search*, matrix.sort); `timeframe_bars_back` (time, time_close); `calc_on_every_history_tick` (strategy).
- Behaviour: strategy order-fill alerts; per-call `alert()` frequency; const/simple/series qualifier checking; text wrapping, bold/italic, font families in drawings and tables; `force_overlay` for drawings; FX conversion.

### Main partial deviations

- `barstate.isnew` is always true (natives/mod.rs:715).
- `syminfo` fundamentals and contract fields are stubs; `syminfo.pointvalue` is always 1.
- `chart.*` reports a fixed dark, standard chart with no visible range.
- `request.security` ignores `currency` and `ignore_invalid_symbol`, and uses the chart symbol's `syminfo` for other symbols.
- `ticker.new/modify/inherit` drop session and adjustment modifiers.
- `str.match` uses Rust regex syntax.
- Declaration parameters `scale`, `max_bars_back`, `calc_bars_count`, `risk_free_rate`, `use_bar_magnifier`, `fill_orders_on_standard_ohlc`, `currency`, `behind_chart`, `explicit_plot_zorder` are accepted and ignored.

## Namespace tables

### Built-in variables, casts and `na` (no namespace)

20 implemented, 2 partial, 0 missing.

| Name | Kind | OpenTern status | Location | Notes |
|---|---|---|---|---|
| `bool` | function | implemented | `crates/pine/src/natives/mod.rs:338` |  |
| `fixnan` | function | implemented | `crates/pine/src/natives/mod.rs:306` |  |
| `float` | function | implemented | `crates/pine/src/natives/mod.rs:331` |  |
| `int` | function | implemented | `crates/pine/src/natives/mod.rs:324` |  |
| `max_bars_back` | function | implemented | `crates/pine/src/natives/mod.rs:362` | No-op: the compiler sizes history buffers itself. |
| `na` | function | implemented | `crates/pine/src/natives/mod.rs:290` | Pure. |
| `nz` | function | implemented | `crates/pine/src/natives/mod.rs:291` |  |
| `string` | function | implemented | `crates/pine/src/natives/mod.rs:339` | Cast; formats with mintick 0.01. |
| `ask` | variable | partial | `crates/pine/src/natives/mod.rs:689` | Stub: always `na`. Needs 1T ask quotes from the host. |
| `bar_index` | variable | implemented | `crates/pine/src/compile.rs:62` | Bar field (`Field`), with history `[n]`. |
| `bid` | variable | partial | `crates/pine/src/natives/mod.rs:688` | Stub: always `na`. Needs 1T bid quotes from the host. |
| `close` | variable | implemented | `crates/pine/src/compile.rs:54` | Bar field (`Field`), with history `[n]`. |
| `high` | variable | implemented | `crates/pine/src/compile.rs:52` | Bar field (`Field`), with history `[n]`. |
| `hl2` | variable | implemented | `crates/pine/src/compile.rs:56` | Bar field (`Field`), with history `[n]`. |
| `hlc3` | variable | implemented | `crates/pine/src/compile.rs:57` | Bar field (`Field`), with history `[n]`. |
| `hlcc4` | variable | implemented | `crates/pine/src/compile.rs:59` | Bar field (`Field`), with history `[n]`. |
| `last_bar_index` | variable | implemented | `crates/pine/src/natives/mod.rs:683` |  |
| `low` | variable | implemented | `crates/pine/src/compile.rs:53` | Bar field (`Field`), with history `[n]`. |
| `na` | variable | implemented | `crates/pine/src/parser.rs:930` | Literal `na` (and `na()` function). |
| `ohlc4` | variable | implemented | `crates/pine/src/compile.rs:58` | Bar field (`Field`), with history `[n]`. |
| `open` | variable | implemented | `crates/pine/src/compile.rs:51` | Bar field (`Field`), with history `[n]`. |
| `volume` | variable | implemented | `crates/pine/src/compile.rs:55` | Bar field (`Field`), with history `[n]`. |

### ta

69 implemented, 0 partial, 0 missing.

| Name | Kind | OpenTern status | Location | Notes |
|---|---|---|---|---|
| `ta.alma` | function | implemented | `crates/pine/src/natives/ta.rs:251` |  |
| `ta.atr` | function | implemented | `crates/pine/src/natives/ta.rs:368` |  |
| `ta.barssince` | function | implemented | `crates/pine/src/natives/ta.rs:617` |  |
| `ta.bb` | function | implemented | `crates/pine/src/natives/ta.rs:494` |  |
| `ta.bbw` | function | implemented | `crates/pine/src/natives/ta.rs:500` |  |
| `ta.cci` | function | implemented | `crates/pine/src/natives/ta.rs:385` |  |
| `ta.change` | function | implemented | `crates/pine/src/natives/ta.rs:318` |  |
| `ta.cmo` | function | implemented | `crates/pine/src/natives/ta.rs:390` |  |
| `ta.cog` | function | implemented | `crates/pine/src/natives/ta.rs:766` |  |
| `ta.correlation` | function | implemented | `crates/pine/src/natives/ta.rs:743` |  |
| `ta.cross` | function | implemented | `crates/pine/src/natives/ta.rs:464` |  |
| `ta.crossover` | function | implemented | `crates/pine/src/natives/ta.rs:454` |  |
| `ta.crossunder` | function | implemented | `crates/pine/src/natives/ta.rs:459` |  |
| `ta.cum` | function | implemented | `crates/pine/src/natives/ta.rs:470` |  |
| `ta.dev` | function | implemented | `crates/pine/src/natives/ta.rs:291` |  |
| `ta.dmi` | function | implemented | `crates/pine/src/natives/ta.rs:411` |  |
| `ta.ema` | function | implemented | `crates/pine/src/natives/ta.rs:224` |  |
| `ta.falling` | function | implemented | `crates/pine/src/natives/ta.rs:611` |  |
| `ta.highest` | function | implemented | `crates/pine/src/natives/ta.rs:296` |  |
| `ta.highestbars` | function | implemented | `crates/pine/src/natives/ta.rs:306` |  |
| `ta.hma` | function | implemented | `crates/pine/src/natives/ta.rs:245` |  |
| `ta.kc` | function | implemented | `crates/pine/src/natives/ta.rs:506` |  |
| `ta.kcw` | function | implemented | `crates/pine/src/natives/ta.rs:511` |  |
| `ta.linreg` | function | implemented | `crates/pine/src/natives/ta.rs:270` |  |
| `ta.lowest` | function | implemented | `crates/pine/src/natives/ta.rs:301` |  |
| `ta.lowestbars` | function | implemented | `crates/pine/src/natives/ta.rs:312` |  |
| `ta.macd` | function | implemented | `crates/pine/src/natives/ta.rs:481` |  |
| `ta.max` | function | implemented | `crates/pine/src/natives/ta.rs:807` |  |
| `ta.median` | function | implemented | `crates/pine/src/natives/ta.rs:709` |  |
| `ta.mfi` | function | implemented | `crates/pine/src/natives/ta.rs:405` |  |
| `ta.min` | function | implemented | `crates/pine/src/natives/ta.rs:818` |  |
| `ta.mode` | function | implemented | `crates/pine/src/natives/ta.rs:718` |  |
| `ta.mom` | function | implemented | `crates/pine/src/natives/ta.rs:340` |  |
| `ta.percentile_linear_interpolation` | function | implemented | `crates/pine/src/natives/ta.rs:780` |  |
| `ta.percentile_nearest_rank` | function | implemented | `crates/pine/src/natives/ta.rs:794` |  |
| `ta.percentrank` | function | implemented | `crates/pine/src/natives/ta.rs:695` |  |
| `ta.pivot_point_levels` | function | implemented | `crates/pine/src/natives/ta.rs:666` |  |
| `ta.pivothigh` | function | implemented | `crates/pine/src/natives/ta.rs:648` |  |
| `ta.pivotlow` | function | implemented | `crates/pine/src/natives/ta.rs:652` |  |
| `ta.range` | function | implemented | `crates/pine/src/natives/ta.rs:727` |  |
| `ta.rci` | function | implemented | `crates/pine/src/natives/ta.rs:656` |  |
| `ta.rising` | function | implemented | `crates/pine/src/natives/ta.rs:605` |  |
| `ta.rma` | function | implemented | `crates/pine/src/natives/ta.rs:229` |  |
| `ta.roc` | function | implemented | `crates/pine/src/natives/ta.rs:346` |  |
| `ta.rsi` | function | implemented | `crates/pine/src/natives/ta.rs:356` |  |
| `ta.sar` | function | implemented | `crates/pine/src/natives/ta.rs:419` |  |
| `ta.sma` | function | implemented | `crates/pine/src/natives/ta.rs:219` |  |
| `ta.stdev` | function | implemented | `crates/pine/src/natives/ta.rs:277` |  |
| `ta.stoch` | function | implemented | `crates/pine/src/natives/ta.rs:376` |  |
| `ta.supertrend` | function | implemented | `crates/pine/src/natives/ta.rs:427` |  |
| `ta.swma` | function | implemented | `crates/pine/src/natives/ta.rs:262` |  |
| `ta.tr` | function | implemented | `crates/pine/src/natives/ta.rs:361` |  |
| `ta.tsi` | function | implemented | `crates/pine/src/natives/ta.rs:591` |  |
| `ta.valuewhen` | function | implemented | `crates/pine/src/natives/ta.rs:629` |  |
| `ta.variance` | function | implemented | `crates/pine/src/natives/ta.rs:284` |  |
| `ta.vwap` | function | implemented | `crates/pine/src/natives/ta.rs:437` |  |
| `ta.vwma` | function | implemented | `crates/pine/src/natives/ta.rs:239` |  |
| `ta.wma` | function | implemented | `crates/pine/src/natives/ta.rs:234` |  |
| `ta.wpr` | function | implemented | `crates/pine/src/natives/ta.rs:516` |  |
| `ta.accdist` | variable | implemented | `crates/pine/src/natives/ta.rs:549` |  |
| `ta.iii` | variable | implemented | `crates/pine/src/natives/ta.rs:579` |  |
| `ta.nvi` | variable | implemented | `crates/pine/src/natives/ta.rs:589` |  |
| `ta.obv` | variable | implemented | `crates/pine/src/natives/ta.rs:532` |  |
| `ta.pvi` | variable | implemented | `crates/pine/src/natives/ta.rs:590` |  |
| `ta.pvt` | variable | implemented | `crates/pine/src/natives/ta.rs:560` |  |
| `ta.tr` | variable | implemented | `crates/pine/src/natives/ta.rs:361` |  |
| `ta.vwap` | variable | implemented | `crates/pine/src/natives/ta.rs:437` |  |
| `ta.wad` | variable | implemented | `crates/pine/src/natives/ta.rs:565` |  |
| `ta.wvad` | variable | implemented | `crates/pine/src/natives/ta.rs:584` |  |

### math

28 implemented, 0 partial, 0 missing.

| Name | Kind | OpenTern status | Location | Notes |
|---|---|---|---|---|
| `math.abs` | function | implemented | `crates/pine/src/natives/mod.rs:365` |  |
| `math.acos` | function | implemented | `crates/pine/src/natives/mod.rs:372` |  |
| `math.asin` | function | implemented | `crates/pine/src/natives/mod.rs:373` |  |
| `math.atan` | function | implemented | `crates/pine/src/natives/mod.rs:374` |  |
| `math.avg` | function | implemented | `crates/pine/src/natives/mod.rs:438` |  |
| `math.ceil` | function | implemented | `crates/pine/src/natives/mod.rs:396` |  |
| `math.cos` | function | implemented | `crates/pine/src/natives/mod.rs:375` |  |
| `math.exp` | function | implemented | `crates/pine/src/natives/mod.rs:378` |  |
| `math.floor` | function | implemented | `crates/pine/src/natives/mod.rs:397` |  |
| `math.log` | function | implemented | `crates/pine/src/natives/mod.rs:379` |  |
| `math.log10` | function | implemented | `crates/pine/src/natives/mod.rs:380` |  |
| `math.max` | function | implemented | `crates/pine/src/natives/mod.rs:430` |  |
| `math.min` | function | implemented | `crates/pine/src/natives/mod.rs:434` |  |
| `math.pow` | function | implemented | `crates/pine/src/natives/mod.rs:421` |  |
| `math.random` | function | implemented | `crates/pine/src/natives/mod.rs:446` | xorshift64* generator: same API and seeding, but sequences differ from TradingView. |
| `math.round` | function | implemented | `crates/pine/src/natives/mod.rs:398` |  |
| `math.round_to_mintick` | function | implemented | `crates/pine/src/natives/mod.rs:412` |  |
| `math.sign` | function | implemented | `crates/pine/src/natives/mod.rs:384` |  |
| `math.sin` | function | implemented | `crates/pine/src/natives/mod.rs:376` |  |
| `math.sqrt` | function | implemented | `crates/pine/src/natives/mod.rs:381` |  |
| `math.sum` | function | implemented | `crates/pine/src/natives/mod.rs:445` |  |
| `math.tan` | function | implemented | `crates/pine/src/natives/mod.rs:377` |  |
| `math.todegrees` | function | implemented | `crates/pine/src/natives/mod.rs:382` |  |
| `math.toradians` | function | implemented | `crates/pine/src/natives/mod.rs:383` |  |
| `math.e` | constant | implemented | `crates/pine/src/compile.rs:1175` |  |
| `math.phi` | constant | implemented | `crates/pine/src/compile.rs:1176` |  |
| `math.pi` | constant | implemented | `crates/pine/src/compile.rs:1174` |  |
| `math.rphi` | constant | implemented | `crates/pine/src/compile.rs:1177` |  |

### str

17 implemented, 1 partial, 0 missing.

| Name | Kind | OpenTern status | Location | Notes |
|---|---|---|---|---|
| `str.contains` | function | implemented | `crates/pine/src/natives/mod.rs:506` |  |
| `str.endswith` | function | implemented | `crates/pine/src/natives/mod.rs:514` |  |
| `str.format` | function | implemented | `crates/pine/src/natives/mod.rs:495` | Java MessageFormat subset: `{0}`, `{0,number,…}` (integer, percent, currency, patterns), `{0,date/time,…}`; no `choice`. |
| `str.format_time` | function | implemented | `crates/pine/src/natives/mod.rs:578` |  |
| `str.length` | function | implemented | `crates/pine/src/natives/mod.rs:499` |  |
| `str.lower` | function | implemented | `crates/pine/src/natives/mod.rs:552` |  |
| `str.match` | function | partial | `crates/pine/src/natives/mod.rs:491` | Uses the Rust `regex` crate: no look-around or back-references (TradingView uses Java-style regex). |
| `str.pos` | function | implemented | `crates/pine/src/natives/mod.rs:518` |  |
| `str.repeat` | function | implemented | `crates/pine/src/natives/mod.rs:568` |  |
| `str.replace` | function | implemented | `crates/pine/src/natives/mod.rs:527` |  |
| `str.replace_all` | function | implemented | `crates/pine/src/natives/mod.rs:542` |  |
| `str.split` | function | implemented | `crates/pine/src/natives/mod.rs:482` |  |
| `str.startswith` | function | implemented | `crates/pine/src/natives/mod.rs:510` |  |
| `str.substring` | function | implemented | `crates/pine/src/natives/mod.rs:561` |  |
| `str.tonumber` | function | implemented | `crates/pine/src/natives/mod.rs:475` |  |
| `str.tostring` | function | implemented | `crates/pine/src/natives/mod.rs:472` |  |
| `str.trim` | function | implemented | `crates/pine/src/natives/mod.rs:560` |  |
| `str.upper` | function | implemented | `crates/pine/src/natives/mod.rs:556` |  |

### array

50 implemented, 5 partial, 0 missing.

| Name | Kind | OpenTern status | Location | Notes |
|---|---|---|---|---|
| `array.abs` | function | implemented | `crates/pine/src/natives/collections.rs:398` |  |
| `array.avg` | function | implemented | `crates/pine/src/natives/collections.rs:307` |  |
| `array.binary_search` | function | partial | `crates/pine/src/natives/collections.rs:453` | `sort_field` parameter missing (sorting arrays of UDT objects by a field); named use is a compile error. |
| `array.binary_search_leftmost` | function | partial | `crates/pine/src/natives/collections.rs:461` | `sort_field` parameter missing (sorting arrays of UDT objects by a field); named use is a compile error. |
| `array.binary_search_rightmost` | function | partial | `crates/pine/src/natives/collections.rs:473` | `sort_field` parameter missing (sorting arrays of UDT objects by a field); named use is a compile error. |
| `array.clear` | function | implemented | `crates/pine/src/natives/collections.rs:248` |  |
| `array.concat` | function | implemented | `crates/pine/src/natives/collections.rs:252` |  |
| `array.copy` | function | implemented | `crates/pine/src/natives/collections.rs:259` |  |
| `array.covariance` | function | implemented | `crates/pine/src/natives/collections.rs:352` |  |
| `array.every` | function | implemented | `crates/pine/src/natives/collections.rs:447` |  |
| `array.fill` | function | implemented | `crates/pine/src/natives/collections.rs:427` |  |
| `array.first` | function | implemented | `crates/pine/src/natives/collections.rs:193` |  |
| `array.from` | function | implemented | `crates/pine/src/natives/collections.rs:179` |  |
| `array.get` | function | implemented | `crates/pine/src/natives/collections.rs:183` |  |
| `array.includes` | function | implemented | `crates/pine/src/natives/collections.rs:282` |  |
| `array.indexof` | function | implemented | `crates/pine/src/natives/collections.rs:285` |  |
| `array.insert` | function | implemented | `crates/pine/src/natives/collections.rs:231` |  |
| `array.join` | function | implemented | `crates/pine/src/natives/collections.rs:438` |  |
| `array.last` | function | implemented | `crates/pine/src/natives/collections.rs:199` |  |
| `array.lastindexof` | function | implemented | `crates/pine/src/natives/collections.rs:294` |  |
| `array.max` | function | implemented | `crates/pine/src/natives/collections.rs:322` |  |
| `array.median` | function | implemented | `crates/pine/src/natives/collections.rs:337` |  |
| `array.min` | function | implemented | `crates/pine/src/natives/collections.rs:315` |  |
| `array.mode` | function | implemented | `crates/pine/src/natives/collections.rs:341` |  |
| `array.new` | function | implemented | `crates/pine/src/natives/collections.rs:168` |  |
| `array.new_bool` | function | implemented | `crates/pine/src/natives/collections.rs:171` |  |
| `array.new_box` | function | implemented | `crates/pine/src/natives/collections.rs:176` |  |
| `array.new_color` | function | implemented | `crates/pine/src/natives/collections.rs:173` |  |
| `array.new_float` | function | implemented | `crates/pine/src/natives/collections.rs:169` |  |
| `array.new_int` | function | implemented | `crates/pine/src/natives/collections.rs:170` |  |
| `array.new_label` | function | implemented | `crates/pine/src/natives/collections.rs:175` |  |
| `array.new_line` | function | implemented | `crates/pine/src/natives/collections.rs:174` |  |
| `array.new_linefill` | function | implemented | `crates/pine/src/natives/collections.rs:178` |  |
| `array.new_string` | function | implemented | `crates/pine/src/natives/collections.rs:172` |  |
| `array.new_table` | function | implemented | `crates/pine/src/natives/collections.rs:177` |  |
| `array.percentile_linear_interpolation` | function | implemented | `crates/pine/src/natives/collections.rs:364` |  |
| `array.percentile_nearest_rank` | function | implemented | `crates/pine/src/natives/collections.rs:373` |  |
| `array.percentrank` | function | implemented | `crates/pine/src/natives/collections.rs:379` |  |
| `array.pop` | function | implemented | `crates/pine/src/natives/collections.rs:219` |  |
| `array.push` | function | implemented | `crates/pine/src/natives/collections.rs:205` |  |
| `array.range` | function | implemented | `crates/pine/src/natives/collections.rs:329` |  |
| `array.remove` | function | implemented | `crates/pine/src/natives/collections.rs:243` |  |
| `array.reverse` | function | implemented | `crates/pine/src/natives/collections.rs:423` |  |
| `array.set` | function | implemented | `crates/pine/src/natives/collections.rs:187` |  |
| `array.shift` | function | implemented | `crates/pine/src/natives/collections.rs:224` |  |
| `array.size` | function | implemented | `crates/pine/src/natives/collections.rs:180` |  |
| `array.slice` | function | implemented | `crates/pine/src/natives/collections.rs:263` |  |
| `array.some` | function | implemented | `crates/pine/src/natives/collections.rs:450` |  |
| `array.sort` | function | partial | `crates/pine/src/natives/collections.rs:409` | `sort_field` parameter missing (sorting arrays of UDT objects by a field); named use is a compile error. |
| `array.sort_indices` | function | partial | `crates/pine/src/natives/collections.rs:415` | `sort_field` parameter missing (sorting arrays of UDT objects by a field); named use is a compile error. |
| `array.standardize` | function | implemented | `crates/pine/src/natives/collections.rs:390` |  |
| `array.stdev` | function | implemented | `crates/pine/src/natives/collections.rs:344` |  |
| `array.sum` | function | implemented | `crates/pine/src/natives/collections.rs:303` |  |
| `array.unshift` | function | implemented | `crates/pine/src/natives/collections.rs:213` |  |
| `array.variance` | function | implemented | `crates/pine/src/natives/collections.rs:348` |  |

### map

11 implemented, 0 partial, 0 missing.

| Name | Kind | OpenTern status | Location | Notes |
|---|---|---|---|---|
| `map.clear` | function | implemented | `crates/pine/src/natives/collections.rs:506` |  |
| `map.contains` | function | implemented | `crates/pine/src/natives/collections.rs:497` |  |
| `map.copy` | function | implemented | `crates/pine/src/natives/collections.rs:518` |  |
| `map.get` | function | implemented | `crates/pine/src/natives/collections.rs:494` |  |
| `map.keys` | function | implemented | `crates/pine/src/natives/collections.rs:510` |  |
| `map.new` | function | implemented | `crates/pine/src/natives/collections.rs:483` |  |
| `map.put` | function | implemented | `crates/pine/src/natives/collections.rs:486` |  |
| `map.put_all` | function | implemented | `crates/pine/src/natives/collections.rs:522` |  |
| `map.remove` | function | implemented | `crates/pine/src/natives/collections.rs:500` |  |
| `map.size` | function | implemented | `crates/pine/src/natives/collections.rs:503` |  |
| `map.values` | function | implemented | `crates/pine/src/natives/collections.rs:514` |  |

### matrix

48 implemented, 1 partial, 0 missing.

| Name | Kind | OpenTern status | Location | Notes |
|---|---|---|---|---|
| `matrix.add_col` | function | implemented | `crates/pine/src/natives/collections.rs:615` |  |
| `matrix.add_row` | function | implemented | `crates/pine/src/natives/collections.rs:582` |  |
| `matrix.avg` | function | implemented | `crates/pine/src/natives/collections.rs:794` |  |
| `matrix.col` | function | implemented | `crates/pine/src/natives/collections.rs:576` |  |
| `matrix.columns` | function | implemented | `crates/pine/src/natives/collections.rs:544` |  |
| `matrix.concat` | function | implemented | `crates/pine/src/natives/collections.rs:1084` |  |
| `matrix.copy` | function | implemented | `crates/pine/src/natives/collections.rs:722` |  |
| `matrix.det` | function | implemented | `crates/pine/src/natives/collections.rs:820` |  |
| `matrix.diff` | function | implemented | `crates/pine/src/natives/collections.rs:755` |  |
| `matrix.eigenvalues` | function | implemented | `crates/pine/src/natives/collections.rs:1184` |  |
| `matrix.eigenvectors` | function | implemented | `crates/pine/src/natives/collections.rs:1189` |  |
| `matrix.elements_count` | function | implemented | `crates/pine/src/natives/collections.rs:547` |  |
| `matrix.fill` | function | implemented | `crates/pine/src/natives/collections.rs:701` |  |
| `matrix.get` | function | implemented | `crates/pine/src/natives/collections.rs:551` |  |
| `matrix.inv` | function | implemented | `crates/pine/src/natives/collections.rs:828` |  |
| `matrix.is_antidiagonal` | function | implemented | `crates/pine/src/natives/collections.rs:1208` |  |
| `matrix.is_antisymmetric` | function | implemented | `crates/pine/src/natives/collections.rs:1216` |  |
| `matrix.is_binary` | function | implemented | `crates/pine/src/natives/collections.rs:1197` |  |
| `matrix.is_diagonal` | function | implemented | `crates/pine/src/natives/collections.rs:1204` |  |
| `matrix.is_identity` | function | implemented | `crates/pine/src/natives/collections.rs:1200` |  |
| `matrix.is_square` | function | implemented | `crates/pine/src/natives/collections.rs:839` |  |
| `matrix.is_stochastic` | function | implemented | `crates/pine/src/natives/collections.rs:1226` |  |
| `matrix.is_symmetric` | function | implemented | `crates/pine/src/natives/collections.rs:1212` |  |
| `matrix.is_triangular` | function | implemented | `crates/pine/src/natives/collections.rs:1220` |  |
| `matrix.is_zero` | function | implemented | `crates/pine/src/natives/collections.rs:1194` |  |
| `matrix.kron` | function | implemented | `crates/pine/src/natives/collections.rs:1150` |  |
| `matrix.max` | function | implemented | `crates/pine/src/natives/collections.rs:807` |  |
| `matrix.median` | function | implemented | `crates/pine/src/natives/collections.rs:812` |  |
| `matrix.min` | function | implemented | `crates/pine/src/natives/collections.rs:802` |  |
| `matrix.mode` | function | implemented | `crates/pine/src/natives/collections.rs:1102` |  |
| `matrix.mult` | function | implemented | `crates/pine/src/natives/collections.rs:758` |  |
| `matrix.new` | function | implemented | `crates/pine/src/natives/collections.rs:534` |  |
| `matrix.pinv` | function | implemented | `crates/pine/src/natives/collections.rs:1169` |  |
| `matrix.pow` | function | implemented | `crates/pine/src/natives/collections.rs:1132` |  |
| `matrix.rank` | function | implemented | `crates/pine/src/natives/collections.rs:1165` |  |
| `matrix.remove_col` | function | implemented | `crates/pine/src/natives/collections.rs:670` |  |
| `matrix.remove_row` | function | implemented | `crates/pine/src/natives/collections.rs:652` |  |
| `matrix.reshape` | function | implemented | `crates/pine/src/natives/collections.rs:737` |  |
| `matrix.reverse` | function | implemented | `crates/pine/src/natives/collections.rs:1105` |  |
| `matrix.row` | function | implemented | `crates/pine/src/natives/collections.rs:570` |  |
| `matrix.rows` | function | implemented | `crates/pine/src/natives/collections.rs:541` |  |
| `matrix.set` | function | implemented | `crates/pine/src/natives/collections.rs:556` |  |
| `matrix.sort` | function | partial | `crates/pine/src/natives/collections.rs:1113` | `sort_field` parameter missing (sorting arrays of UDT objects by a field); named use is a compile error. |
| `matrix.submatrix` | function | implemented | `crates/pine/src/natives/collections.rs:870` |  |
| `matrix.sum` | function | implemented | `crates/pine/src/natives/collections.rs:752` |  |
| `matrix.swap_columns` | function | implemented | `crates/pine/src/natives/collections.rs:856` |  |
| `matrix.swap_rows` | function | implemented | `crates/pine/src/natives/collections.rs:843` |  |
| `matrix.trace` | function | implemented | `crates/pine/src/natives/collections.rs:816` |  |
| `matrix.transpose` | function | implemented | `crates/pine/src/natives/collections.rs:727` |  |

### color

25 implemented, 0 partial, 0 missing.

| Name | Kind | OpenTern status | Location | Notes |
|---|---|---|---|---|
| `color` | function | implemented | `crates/pine/src/natives/mod.rs:340` |  |
| `color.b` | function | implemented | `crates/pine/src/natives/mod.rs:602` |  |
| `color.from_gradient` | function | implemented | `crates/pine/src/natives/mod.rs:611` |  |
| `color.g` | function | implemented | `crates/pine/src/natives/mod.rs:601` |  |
| `color.new` | function | implemented | `crates/pine/src/natives/mod.rs:585` |  |
| `color.r` | function | implemented | `crates/pine/src/natives/mod.rs:600` |  |
| `color.rgb` | function | implemented | `crates/pine/src/natives/mod.rs:591` |  |
| `color.t` | function | implemented | `crates/pine/src/natives/mod.rs:603` |  |
| `color.aqua` | constant | implemented | `crates/pine/src/compile.rs:1165 (value.rs:159)` |  |
| `color.black` | constant | implemented | `crates/pine/src/compile.rs:1165 (value.rs:159)` |  |
| `color.blue` | constant | implemented | `crates/pine/src/compile.rs:1165 (value.rs:159)` |  |
| `color.fuchsia` | constant | implemented | `crates/pine/src/compile.rs:1165 (value.rs:159)` |  |
| `color.gray` | constant | implemented | `crates/pine/src/compile.rs:1165 (value.rs:159)` |  |
| `color.green` | constant | implemented | `crates/pine/src/compile.rs:1165 (value.rs:159)` |  |
| `color.lime` | constant | implemented | `crates/pine/src/compile.rs:1165 (value.rs:159)` |  |
| `color.maroon` | constant | implemented | `crates/pine/src/compile.rs:1165 (value.rs:159)` |  |
| `color.navy` | constant | implemented | `crates/pine/src/compile.rs:1165 (value.rs:159)` |  |
| `color.olive` | constant | implemented | `crates/pine/src/compile.rs:1165 (value.rs:159)` |  |
| `color.orange` | constant | implemented | `crates/pine/src/compile.rs:1165 (value.rs:159)` |  |
| `color.purple` | constant | implemented | `crates/pine/src/compile.rs:1165 (value.rs:159)` |  |
| `color.red` | constant | implemented | `crates/pine/src/compile.rs:1165 (value.rs:159)` |  |
| `color.silver` | constant | implemented | `crates/pine/src/compile.rs:1165 (value.rs:159)` |  |
| `color.teal` | constant | implemented | `crates/pine/src/compile.rs:1165 (value.rs:159)` |  |
| `color.white` | constant | implemented | `crates/pine/src/compile.rs:1165 (value.rs:159)` |  |
| `color.yellow` | constant | implemented | `crates/pine/src/compile.rs:1165 (value.rs:159)` |  |

### input

14 implemented, 0 partial, 0 missing.

| Name | Kind | OpenTern status | Location | Notes |
|---|---|---|---|---|
| `input` | function | implemented | `crates/pine/src/compile.rs:3544` | All reference params incl. `options`, `inline`, `group`, `tooltip`, `confirm`, `display`, `active`. v4 `input(type=…)` form also accepted. |
| `input.bool` | function | implemented | `crates/pine/src/compile.rs:3544` | All reference params incl. `options`, `inline`, `group`, `tooltip`, `confirm`, `display`, `active`. v4 `input(type=…)` form also accepted. |
| `input.color` | function | implemented | `crates/pine/src/compile.rs:3544` | All reference params incl. `options`, `inline`, `group`, `tooltip`, `confirm`, `display`, `active`. v4 `input(type=…)` form also accepted. |
| `input.enum` | function | implemented | `crates/pine/src/compile.rs:3544` | All reference params incl. `options`, `inline`, `group`, `tooltip`, `confirm`, `display`, `active`. v4 `input(type=…)` form also accepted. |
| `input.float` | function | implemented | `crates/pine/src/compile.rs:3544` | All reference params incl. `options`, `inline`, `group`, `tooltip`, `confirm`, `display`, `active`. v4 `input(type=…)` form also accepted. |
| `input.int` | function | implemented | `crates/pine/src/compile.rs:3544` | All reference params incl. `options`, `inline`, `group`, `tooltip`, `confirm`, `display`, `active`. v4 `input(type=…)` form also accepted. |
| `input.price` | function | implemented | `crates/pine/src/compile.rs:3544` | `confirm=true` opens the Confirm Inputs dialog (pine_host.rs:281); picking the price by clicking the chart not verified. |
| `input.session` | function | implemented | `crates/pine/src/compile.rs:3544` | All reference params incl. `options`, `inline`, `group`, `tooltip`, `confirm`, `display`, `active`. v4 `input(type=…)` form also accepted. |
| `input.source` | function | implemented | `crates/pine/src/compile.rs:3544` | All reference params incl. `options`, `inline`, `group`, `tooltip`, `confirm`, `display`, `active`. v4 `input(type=…)` form also accepted. |
| `input.string` | function | implemented | `crates/pine/src/compile.rs:3544` | All reference params incl. `options`, `inline`, `group`, `tooltip`, `confirm`, `display`, `active`. v4 `input(type=…)` form also accepted. |
| `input.symbol` | function | implemented | `crates/pine/src/compile.rs:3544` | All reference params incl. `options`, `inline`, `group`, `tooltip`, `confirm`, `display`, `active`. v4 `input(type=…)` form also accepted. |
| `input.text_area` | function | implemented | `crates/pine/src/compile.rs:3544` | All reference params incl. `options`, `inline`, `group`, `tooltip`, `confirm`, `display`, `active`. v4 `input(type=…)` form also accepted. |
| `input.time` | function | implemented | `crates/pine/src/compile.rs:3544` | `confirm=true` opens the Confirm Inputs dialog on adding the script (pine_host.rs:281); picking the time by clicking the chart not verified. |
| `input.timeframe` | function | implemented | `crates/pine/src/compile.rs:3544` | All reference params incl. `options`, `inline`, `group`, `tooltip`, `confirm`, `display`, `active`. v4 `input(type=…)` form also accepted. |

### request

0 implemented, 3 partial, 8 missing.

| Name | Kind | OpenTern status | Location | Notes |
|---|---|---|---|---|
| `request.currency_rate` | function | partial | `crates/pine/src/natives/mod.rs:826` | Returns 1 for the same currency; any other pair is a runtime error. Needs FX rates from the host. |
| `request.dividends` | function | missing | — | Not in OpenTern. Needs dividend history from the host. |
| `request.earnings` | function | missing | — | Not in OpenTern. Needs earnings history from the host. |
| `request.economic` | function | missing | — | Not in OpenTern. Needs macro-economic series by country code from the host. |
| `request.financial` | function | missing | — | Not in OpenTern. Needs company fundamentals (FactSet-like financial_id series) from the host. |
| `request.footprint` | function | missing | — | Not in OpenTern. Needs intrabar volume-at-price with aggressor side (footprint) from the host. |
| `request.quandl` | function | missing | — | Not in OpenTern. Needs Nasdaq Data Link (Quandl) series (deprecated upstream) from the host. |
| `request.security` | function | partial | `crates/pine/src/compile.rs:3291` | Runtime in crates/pine/src/natives/security.rs:148. `symbol, timeframe, expression, gaps, lookahead` honoured. `currency` and `ignore_invalid_symbol` accepted but ignored (an unknown symbol simply stays `na`); `calc_bars_count` dropped. Other symbols/lower timeframes come from host feeds (`Env::feeds`), fetched on demand (`na` until loaded). Inside the request, `syminfo.*` for another symbol is the chart's (only tickerid/type change). At most 4 nested requests; the expression is recompiled from the statements it depends on (some `var`/`:=` patterns are rejected). |
| `request.security_lower_tf` | function | partial | `crates/pine/src/compile.rs:3291` | Returns arrays (tuple of arrays for tuples). `currency`, `ignore_invalid_symbol`, `ignore_invalid_timeframe` accepted but ignored. Needs lower-timeframe feeds from the host. |
| `request.seed` | function | missing | — | Not in OpenTern. Needs GitHub-hosted Pine Seeds data from the host. |
| `request.splits` | function | missing | — | Not in OpenTern. Needs split history from the host. |

### strategy

88 implemented, 8 partial, 0 missing.

| Name | Kind | OpenTern status | Location | Notes |
|---|---|---|---|---|
| `strategy.cancel` | function | implemented | `crates/pine/src/natives/strategy.rs:258` |  |
| `strategy.cancel_all` | function | implemented | `crates/pine/src/natives/strategy.rs:265` |  |
| `strategy.close` | function | partial | `crates/pine/src/natives/strategy.rs:210` | `alert_message`, `disable_alert` ignored; `immediately` honoured. |
| `strategy.close_all` | function | partial | `crates/pine/src/natives/strategy.rs:241` | `alert_message`, `disable_alert` ignored; `immediately` honoured. |
| `strategy.closedtrades.commission` | function | implemented | `crates/pine/src/natives/strategy.rs:516` |  |
| `strategy.closedtrades.entry_bar_index` | function | implemented | `crates/pine/src/natives/strategy.rs:484` |  |
| `strategy.closedtrades.entry_comment` | function | implemented | `crates/pine/src/natives/strategy.rs:504` |  |
| `strategy.closedtrades.entry_id` | function | implemented | `crates/pine/src/natives/strategy.rs:498` |  |
| `strategy.closedtrades.entry_price` | function | implemented | `crates/pine/src/natives/strategy.rs:478` |  |
| `strategy.closedtrades.entry_time` | function | implemented | `crates/pine/src/natives/strategy.rs:490` |  |
| `strategy.closedtrades.exit_bar_index` | function | implemented | `crates/pine/src/natives/strategy.rs:487` |  |
| `strategy.closedtrades.exit_comment` | function | implemented | `crates/pine/src/natives/strategy.rs:507` |  |
| `strategy.closedtrades.exit_id` | function | implemented | `crates/pine/src/natives/strategy.rs:501` |  |
| `strategy.closedtrades.exit_price` | function | implemented | `crates/pine/src/natives/strategy.rs:481` |  |
| `strategy.closedtrades.exit_time` | function | implemented | `crates/pine/src/natives/strategy.rs:494` |  |
| `strategy.closedtrades.max_drawdown` | function | implemented | `crates/pine/src/natives/strategy.rs:525` |  |
| `strategy.closedtrades.max_drawdown_percent` | function | implemented | `crates/pine/src/natives/strategy.rs:532` |  |
| `strategy.closedtrades.max_runup` | function | implemented | `crates/pine/src/natives/strategy.rs:522` |  |
| `strategy.closedtrades.max_runup_percent` | function | implemented | `crates/pine/src/natives/strategy.rs:528` |  |
| `strategy.closedtrades.profit` | function | implemented | `crates/pine/src/natives/strategy.rs:510` |  |
| `strategy.closedtrades.profit_percent` | function | implemented | `crates/pine/src/natives/strategy.rs:513` |  |
| `strategy.closedtrades.size` | function | implemented | `crates/pine/src/natives/strategy.rs:519` |  |
| `strategy.convert_to_account` | function | partial | `crates/pine/src/natives/strategy.rs:318` | Identity: no currency conversion (needs FX rates). |
| `strategy.convert_to_symbol` | function | partial | `crates/pine/src/natives/strategy.rs:322` | Identity: no currency conversion (needs FX rates). |
| `strategy.default_entry_qty` | function | implemented | `crates/pine/src/natives/strategy.rs:326` |  |
| `strategy.entry` | function | partial | `crates/pine/src/natives/strategy.rs:139` | Orders, limit/stop, OCA honoured. `alert_message`, `disable_alert` ignored (no order-fill alerts). v4 `when` accepted. |
| `strategy.exit` | function | partial | `crates/pine/src/natives/strategy.rs:142` | profit/limit/loss/stop/trailing, qty/qty_percent, comment_* honoured. `alert_*`, `disable_alert` ignored. |
| `strategy.opentrades.commission` | function | implemented | `crates/pine/src/natives/strategy.rs:567` |  |
| `strategy.opentrades.entry_bar_index` | function | implemented | `crates/pine/src/natives/strategy.rs:541` |  |
| `strategy.opentrades.entry_comment` | function | implemented | `crates/pine/src/natives/strategy.rs:551` |  |
| `strategy.opentrades.entry_id` | function | implemented | `crates/pine/src/natives/strategy.rs:548` |  |
| `strategy.opentrades.entry_price` | function | implemented | `crates/pine/src/natives/strategy.rs:538` |  |
| `strategy.opentrades.entry_time` | function | implemented | `crates/pine/src/natives/strategy.rs:544` |  |
| `strategy.opentrades.max_drawdown` | function | implemented | `crates/pine/src/natives/strategy.rs:588` |  |
| `strategy.opentrades.max_drawdown_percent` | function | implemented | `crates/pine/src/natives/strategy.rs:582` |  |
| `strategy.opentrades.max_runup` | function | implemented | `crates/pine/src/natives/strategy.rs:570` |  |
| `strategy.opentrades.max_runup_percent` | function | implemented | `crates/pine/src/natives/strategy.rs:576` |  |
| `strategy.opentrades.profit` | function | implemented | `crates/pine/src/natives/strategy.rs:557` |  |
| `strategy.opentrades.profit_percent` | function | implemented | `crates/pine/src/natives/strategy.rs:562` |  |
| `strategy.opentrades.size` | function | implemented | `crates/pine/src/natives/strategy.rs:554` |  |
| `strategy.order` | function | partial | `crates/pine/src/natives/strategy.rs:140` | Orders, limit/stop, OCA honoured. `alert_message`, `disable_alert` ignored (no order-fill alerts). v4 `when` accepted. |
| `strategy.risk.allow_entry_in` | function | implemented | `crates/pine/src/natives/strategy.rs:271` | Enforced (engine/src/broker.rs:982). |
| `strategy.risk.max_cons_loss_days` | function | implemented | `crates/pine/src/natives/strategy.rs:299` | Enforced by the broker (engine/src/broker.rs:575). `alert_message` ignored. |
| `strategy.risk.max_drawdown` | function | implemented | `crates/pine/src/natives/strategy.rs:281` | Enforced by the broker (engine/src/broker.rs:575). `alert_message` ignored. |
| `strategy.risk.max_intraday_filled_orders` | function | implemented | `crates/pine/src/natives/strategy.rs:307` | Enforced by the broker (engine/src/broker.rs:575). `alert_message` ignored. |
| `strategy.risk.max_intraday_loss` | function | implemented | `crates/pine/src/natives/strategy.rs:290` | Enforced by the broker (engine/src/broker.rs:575). `alert_message` ignored. |
| `strategy.risk.max_position_size` | function | implemented | `crates/pine/src/natives/strategy.rs:314` | Enforced (engine/src/broker.rs:1005). |
| `strategy.account_currency` | variable | partial | `crates/pine/src/natives/strategy.rs:457` | Symbol currency; `strategy(currency=…)` ignored. |
| `strategy.avg_losing_trade` | variable | implemented | `crates/pine/src/natives/strategy.rs:469` |  |
| `strategy.avg_losing_trade_percent` | variable | implemented | `crates/pine/src/natives/strategy.rs:406` |  |
| `strategy.avg_trade` | variable | implemented | `crates/pine/src/natives/strategy.rs:461` |  |
| `strategy.avg_trade_percent` | variable | implemented | `crates/pine/src/natives/strategy.rs:473` |  |
| `strategy.avg_winning_trade` | variable | implemented | `crates/pine/src/natives/strategy.rs:465` |  |
| `strategy.avg_winning_trade_percent` | variable | implemented | `crates/pine/src/natives/strategy.rs:402` |  |
| `strategy.closedtrades` | variable | implemented | `crates/pine/src/natives/strategy.rs:418` |  |
| `strategy.closedtrades.first_index` | variable | implemented | `crates/pine/src/natives/strategy.rs:536` | Always 0: OpenTern keeps every closed trade (no 9000-trade trim). |
| `strategy.equity` | variable | implemented | `crates/pine/src/natives/strategy.rs:344` |  |
| `strategy.eventrades` | variable | implemented | `crates/pine/src/natives/strategy.rs:434` |  |
| `strategy.grossloss` | variable | implemented | `crates/pine/src/natives/strategy.rs:414` |  |
| `strategy.grossloss_percent` | variable | implemented | `crates/pine/src/natives/strategy.rs:380` |  |
| `strategy.grossprofit` | variable | implemented | `crates/pine/src/natives/strategy.rs:410` |  |
| `strategy.grossprofit_percent` | variable | implemented | `crates/pine/src/natives/strategy.rs:375` |  |
| `strategy.initial_capital` | variable | implemented | `crates/pine/src/natives/strategy.rs:349` |  |
| `strategy.losstrades` | variable | implemented | `crates/pine/src/natives/strategy.rs:430` |  |
| `strategy.margin_liquidation_price` | variable | implemented | `crates/pine/src/natives/strategy.rs:393` |  |
| `strategy.max_contracts_held_all` | variable | implemented | `crates/pine/src/natives/strategy.rs:443` |  |
| `strategy.max_contracts_held_long` | variable | implemented | `crates/pine/src/natives/strategy.rs:449` |  |
| `strategy.max_contracts_held_short` | variable | implemented | `crates/pine/src/natives/strategy.rs:453` |  |
| `strategy.max_drawdown` | variable | implemented | `crates/pine/src/natives/strategy.rs:438` |  |
| `strategy.max_drawdown_percent` | variable | implemented | `crates/pine/src/natives/strategy.rs:385` |  |
| `strategy.max_runup` | variable | implemented | `crates/pine/src/natives/strategy.rs:442` |  |
| `strategy.max_runup_percent` | variable | implemented | `crates/pine/src/natives/strategy.rs:389` |  |
| `strategy.netprofit` | variable | implemented | `crates/pine/src/natives/strategy.rs:353` |  |
| `strategy.netprofit_percent` | variable | implemented | `crates/pine/src/natives/strategy.rs:354` |  |
| `strategy.openprofit` | variable | implemented | `crates/pine/src/natives/strategy.rs:359` |  |
| `strategy.openprofit_percent` | variable | implemented | `crates/pine/src/natives/strategy.rs:364` |  |
| `strategy.opentrades` | variable | implemented | `crates/pine/src/natives/strategy.rs:422` |  |
| `strategy.opentrades.capital_held` | variable | implemented | `crates/pine/src/natives/strategy.rs:397` |  |
| `strategy.position_avg_price` | variable | implemented | `crates/pine/src/natives/strategy.rs:335` |  |
| `strategy.position_entry_name` | variable | implemented | `crates/pine/src/natives/strategy.rs:340` |  |
| `strategy.position_size` | variable | implemented | `crates/pine/src/natives/strategy.rs:331` |  |
| `strategy.wintrades` | variable | implemented | `crates/pine/src/natives/strategy.rs:426` |  |
| `strategy.cash` | constant | implemented | `crates/pine/src/compile.rs:1225` |  |
| `strategy.commission.cash_per_contract` | constant | implemented | `crates/pine/src/compile.rs:1213 (prefix)` |  |
| `strategy.commission.cash_per_order` | constant | implemented | `crates/pine/src/compile.rs:1213 (prefix)` |  |
| `strategy.commission.percent` | constant | implemented | `crates/pine/src/compile.rs:1213 (prefix)` |  |
| `strategy.direction.all` | constant | implemented | `crates/pine/src/compile.rs:1214 (prefix)` |  |
| `strategy.direction.long` | constant | implemented | `crates/pine/src/natives/strategy.rs:273` |  |
| `strategy.direction.short` | constant | implemented | `crates/pine/src/natives/strategy.rs:274` |  |
| `strategy.fixed` | constant | implemented | `crates/pine/src/compile.rs:1225` |  |
| `strategy.long` | constant | implemented | `crates/pine/src/compile.rs:1187` |  |
| `strategy.oca.cancel` | constant | implemented | `crates/pine/src/natives/strategy.rs:34` |  |
| `strategy.oca.none` | constant | implemented | `crates/pine/src/compile.rs:1215 (prefix)` |  |
| `strategy.oca.reduce` | constant | implemented | `crates/pine/src/natives/strategy.rs:35` |  |
| `strategy.percent_of_equity` | constant | implemented | `crates/pine/src/compile.rs:1225` |  |
| `strategy.short` | constant | implemented | `crates/pine/src/compile.rs:1188` |  |

### syminfo

15 implemented, 27 partial, 0 missing.

| Name | Kind | OpenTern status | Location | Notes |
|---|---|---|---|---|
| `syminfo.prefix` | function | implemented | `crates/pine/src/natives/mod.rs:751` | Variable and `syminfo.prefix(symbol)` form. |
| `syminfo.ticker` | function | implemented | `crates/pine/src/natives/mod.rs:738` | Variable and `syminfo.ticker(symbol)` form. Host: `Symbol::id` (pine_host.rs:112). |
| `syminfo.basecurrency` | variable | implemented | `crates/pine/src/natives/mod.rs:763` | Derived by stripping the quote currency from the ticker (pairs only). |
| `syminfo.country` | variable | partial | `crates/pine/src/natives/mod.rs:781` | Stub: always "". Needs company profile data from the host. |
| `syminfo.currency` | variable | implemented | `crates/pine/src/natives/mod.rs:762` | Host `Symbol::currency`. |
| `syminfo.current_contract` | variable | partial | `crates/pine/src/natives/mod.rs:929` | Stub: always `na`. Needs futures contract data from the host. |
| `syminfo.description` | variable | implemented | `crates/pine/src/natives/mod.rs:758` | Host `Symbol::description`. |
| `syminfo.employees` | variable | partial | `crates/pine/src/natives/mod.rs:930` | Stub: always `na`. Needs analyst/fundamental data from the host. |
| `syminfo.expiration_date` | variable | partial | `crates/pine/src/natives/mod.rs:931` | Stub: always `na`. Needs futures contract data from the host. |
| `syminfo.industry` | variable | partial | `crates/pine/src/natives/mod.rs:783` | Stub: always "". Needs company profile data from the host. |
| `syminfo.isin` | variable | partial | `crates/pine/src/natives/mod.rs:932` | Stub: always `na`. Needs analyst/fundamental data from the host. |
| `syminfo.main_tickerid` | variable | implemented | `crates/pine/src/natives/mod.rs:747` |  |
| `syminfo.mincontract` | variable | implemented | `crates/pine/src/natives/mod.rs:770` | Host `Symbol::min_qty` (1e-8 when unknown). |
| `syminfo.minmove` | variable | implemented | `crates/pine/src/natives/mod.rs:784` |  |
| `syminfo.mintick` | variable | implemented | `crates/pine/src/natives/mod.rs:769` | Host `Symbol::tick_size` (0.01 when unknown). |
| `syminfo.pointvalue` | variable | partial | `crates/pine/src/natives/mod.rs:776` | Always 1.0. Needs contract multiplier from the host (futures). |
| `syminfo.prefix` | variable | implemented | `crates/pine/src/natives/mod.rs:751` | Variable and `syminfo.prefix(symbol)` form. |
| `syminfo.pricescale` | variable | implemented | `crates/pine/src/natives/mod.rs:788` |  |
| `syminfo.recommendations_buy` | variable | partial | `crates/pine/src/natives/mod.rs:933` | Stub: always `na`. Needs analyst/fundamental data from the host. |
| `syminfo.recommendations_buy_strong` | variable | partial | `crates/pine/src/natives/mod.rs:934` | Stub: always `na`. Needs analyst/fundamental data from the host. |
| `syminfo.recommendations_date` | variable | partial | `crates/pine/src/natives/mod.rs:935` | Stub: always `na`. Needs analyst/fundamental data from the host. |
| `syminfo.recommendations_hold` | variable | partial | `crates/pine/src/natives/mod.rs:936` | Stub: always `na`. Needs analyst/fundamental data from the host. |
| `syminfo.recommendations_sell` | variable | partial | `crates/pine/src/natives/mod.rs:937` | Stub: always `na`. Needs analyst/fundamental data from the host. |
| `syminfo.recommendations_sell_strong` | variable | partial | `crates/pine/src/natives/mod.rs:938` | Stub: always `na`. Needs analyst/fundamental data from the host. |
| `syminfo.recommendations_total` | variable | partial | `crates/pine/src/natives/mod.rs:939` | Stub: always `na`. Needs analyst/fundamental data from the host. |
| `syminfo.root` | variable | partial | `crates/pine/src/natives/mod.rs:745` | Same as `syminfo.ticker`; futures root not derived. |
| `syminfo.sector` | variable | partial | `crates/pine/src/natives/mod.rs:782` | Stub: always "". Needs company profile data from the host. |
| `syminfo.session` | variable | partial | `crates/pine/src/natives/mod.rs:779` | Always "regular". |
| `syminfo.shareholders` | variable | partial | `crates/pine/src/natives/mod.rs:940` | Stub: always `na`. Needs analyst/fundamental data from the host. |
| `syminfo.shares_outstanding_float` | variable | partial | `crates/pine/src/natives/mod.rs:941` | Stub: always `na`. Needs analyst/fundamental data from the host. |
| `syminfo.shares_outstanding_total` | variable | partial | `crates/pine/src/natives/mod.rs:942` | Stub: always `na`. Needs analyst/fundamental data from the host. |
| `syminfo.target_price_average` | variable | partial | `crates/pine/src/natives/mod.rs:943` | Stub: always `na`. Needs analyst/fundamental data from the host. |
| `syminfo.target_price_date` | variable | partial | `crates/pine/src/natives/mod.rs:944` | Stub: always `na`. Needs analyst/fundamental data from the host. |
| `syminfo.target_price_estimates` | variable | partial | `crates/pine/src/natives/mod.rs:945` | Stub: always `na`. Needs analyst/fundamental data from the host. |
| `syminfo.target_price_high` | variable | partial | `crates/pine/src/natives/mod.rs:946` | Stub: always `na`. Needs analyst/fundamental data from the host. |
| `syminfo.target_price_low` | variable | partial | `crates/pine/src/natives/mod.rs:947` | Stub: always `na`. Needs analyst/fundamental data from the host. |
| `syminfo.target_price_median` | variable | partial | `crates/pine/src/natives/mod.rs:948` | Stub: always `na`. Needs analyst/fundamental data from the host. |
| `syminfo.ticker` | variable | implemented | `crates/pine/src/natives/mod.rs:738` | Variable and `syminfo.ticker(symbol)` form. Host: `Symbol::id` (pine_host.rs:112). |
| `syminfo.tickerid` | variable | implemented | `crates/pine/src/natives/mod.rs:746` |  |
| `syminfo.timezone` | variable | implemented | `crates/pine/src/natives/mod.rs:777` | Host `Symbol::timezone`. |
| `syminfo.type` | variable | implemented | `crates/pine/src/natives/mod.rs:778` | crypto/stock/fund/index/forex/futures (pine_host.rs:15). No dr/cfd/bond/warrant/structured/right/economic. |
| `syminfo.volumetype` | variable | partial | `crates/pine/src/natives/mod.rs:780` | Always "base". |

### timeframe

13 implemented, 1 partial, 0 missing.

| Name | Kind | OpenTern status | Location | Notes |
|---|---|---|---|---|
| `timeframe.change` | function | implemented | `crates/pine/src/natives/mod.rs:902` |  |
| `timeframe.from_seconds` | function | implemented | `crates/pine/src/natives/mod.rs:883` |  |
| `timeframe.in_seconds` | function | implemented | `crates/pine/src/natives/mod.rs:876` |  |
| `timeframe.isdaily` | variable | implemented | `crates/pine/src/natives/mod.rs:857` |  |
| `timeframe.isdwm` | variable | implemented | `crates/pine/src/natives/mod.rs:866` |  |
| `timeframe.isintraday` | variable | implemented | `crates/pine/src/natives/mod.rs:856` |  |
| `timeframe.isminutes` | variable | implemented | `crates/pine/src/natives/mod.rs:871` |  |
| `timeframe.ismonthly` | variable | implemented | `crates/pine/src/natives/mod.rs:862` |  |
| `timeframe.isseconds` | variable | implemented | `crates/pine/src/natives/mod.rs:867` |  |
| `timeframe.isticks` | variable | partial | `crates/pine/src/natives/mod.rs:875` | Always false: no tick charts. |
| `timeframe.isweekly` | variable | implemented | `crates/pine/src/natives/mod.rs:858` |  |
| `timeframe.main_period` | variable | implemented | `crates/pine/src/natives/mod.rs:845` |  |
| `timeframe.multiplier` | variable | implemented | `crates/pine/src/natives/mod.rs:849` |  |
| `timeframe.period` | variable | implemented | `crates/pine/src/natives/mod.rs:841` |  |

### session

5 implemented, 4 partial, 0 missing.

| Name | Kind | OpenTern status | Location | Notes |
|---|---|---|---|---|
| `session.isfirstbar` | variable | implemented | `crates/pine/src/natives/mod.rs:721` |  |
| `session.isfirstbar_regular` | variable | partial | `crates/pine/src/natives/mod.rs:722` | Same as `session.isfirstbar` (no regular/extended split). |
| `session.islastbar` | variable | implemented | `crates/pine/src/natives/mod.rs:723` |  |
| `session.islastbar_regular` | variable | partial | `crates/pine/src/natives/mod.rs:724` | Same as `session.islastbar`. |
| `session.ismarket` | variable | implemented | `crates/pine/src/natives/mod.rs:728` |  |
| `session.ispostmarket` | variable | implemented | `crates/pine/src/natives/mod.rs:733` |  |
| `session.ispremarket` | variable | implemented | `crates/pine/src/natives/mod.rs:729` |  |
| `session.extended` | constant | partial | `crates/pine/src/compile.rs:1217 (prefix)` | Accepted; `ticker.new/modify` drop the session (no extended/regular data switch). |
| `session.regular` | constant | partial | `crates/pine/src/compile.rs:1217 (prefix)` | Accepted; `ticker.new/modify` drop the session (no extended/regular data switch). |

### barstate

6 implemented, 1 partial, 0 missing.

| Name | Kind | OpenTern status | Location | Notes |
|---|---|---|---|---|
| `barstate.isconfirmed` | variable | implemented | `crates/pine/src/natives/mod.rs:716` |  |
| `barstate.isfirst` | variable | implemented | `crates/pine/src/natives/mod.rs:708` |  |
| `barstate.ishistory` | variable | implemented | `crates/pine/src/natives/mod.rs:713` |  |
| `barstate.islast` | variable | implemented | `crates/pine/src/natives/mod.rs:709` |  |
| `barstate.islastconfirmedhistory` | variable | implemented | `crates/pine/src/natives/mod.rs:717` |  |
| `barstate.isnew` | variable | partial | `crates/pine/src/natives/mod.rs:715` | Always true: wrong on realtime ticks after the first of a bar. |
| `barstate.isrealtime` | variable | implemented | `crates/pine/src/natives/mod.rs:714` |  |

### chart

5 implemented, 11 partial, 0 missing.

| Name | Kind | OpenTern status | Location | Notes |
|---|---|---|---|---|
| `chart.point.copy` | function | implemented | `crates/pine/src/natives/draw.rs:358` | Function form. Method form `p.copy()` not verified: native method families exclude `chart.point` (natives/mod.rs:207). |
| `chart.point.from_index` | function | implemented | `crates/pine/src/natives/draw.rs:344` |  |
| `chart.point.from_time` | function | implemented | `crates/pine/src/natives/draw.rs:347` |  |
| `chart.point.new` | function | implemented | `crates/pine/src/natives/draw.rs:341` |  |
| `chart.point.now` | function | implemented | `crates/pine/src/natives/draw.rs:350` |  |
| `chart.bg_color` | variable | partial | `crates/pine/src/natives/mod.rs:692` | Fixed dark theme colour; host theme not passed. |
| `chart.fg_color` | variable | partial | `crates/pine/src/natives/mod.rs:693` | Fixed white; host theme not passed. |
| `chart.is_heikinashi` | variable | partial | `crates/pine/src/natives/mod.rs:695` | Always false; chart type not passed from the host. |
| `chart.is_kagi` | variable | partial | `crates/pine/src/natives/mod.rs:696` | Always false; chart type not passed from the host. |
| `chart.is_linebreak` | variable | partial | `crates/pine/src/natives/mod.rs:697` | Always false; chart type not passed from the host. |
| `chart.is_pnf` | variable | partial | `crates/pine/src/natives/mod.rs:698` | Always false; chart type not passed from the host. |
| `chart.is_range` | variable | partial | `crates/pine/src/natives/mod.rs:699` | Always false; chart type not passed from the host. |
| `chart.is_renko` | variable | partial | `crates/pine/src/natives/mod.rs:700` | Always false; chart type not passed from the host. |
| `chart.is_standard` | variable | partial | `crates/pine/src/natives/mod.rs:694` | Always true. |
| `chart.left_visible_bar_time` | variable | partial | `crates/pine/src/natives/mod.rs:702` | Always 0: viewport not passed (scripts run on every loaded bar). |
| `chart.right_visible_bar_time` | variable | partial | `crates/pine/src/natives/mod.rs:703` | Last bar time, not the viewport edge. |

### line

28 implemented, 1 partial, 0 missing.

| Name | Kind | OpenTern status | Location | Notes |
|---|---|---|---|---|
| `line` | function | implemented | `crates/pine/src/natives/mod.rs:922` | Cast (identity). |
| `line.copy` | function | implemented | `crates/pine/src/natives/draw.rs:540` |  |
| `line.delete` | function | implemented | `crates/pine/src/natives/draw.rs:539` |  |
| `line.get_price` | function | implemented | `crates/pine/src/natives/draw.rs:527` |  |
| `line.get_x1` | function | implemented | `crates/pine/src/natives/draw.rs:523` |  |
| `line.get_x2` | function | implemented | `crates/pine/src/natives/draw.rs:524` |  |
| `line.get_y1` | function | implemented | `crates/pine/src/natives/draw.rs:525` |  |
| `line.get_y2` | function | implemented | `crates/pine/src/natives/draw.rs:526` |  |
| `line.new` | function | partial | `crates/pine/src/natives/draw.rs:455` | (x1, y1, x2, y2) and chart.point forms. `force_overlay` ignored. |
| `line.set_color` | function | implemented | `crates/pine/src/natives/draw.rs:498` |  |
| `line.set_extend` | function | implemented | `crates/pine/src/natives/draw.rs:495` |  |
| `line.set_first_point` | function | implemented | `crates/pine/src/natives/draw.rs:507` |  |
| `line.set_second_point` | function | implemented | `crates/pine/src/natives/draw.rs:515` |  |
| `line.set_style` | function | implemented | `crates/pine/src/natives/draw.rs:501` |  |
| `line.set_width` | function | implemented | `crates/pine/src/natives/draw.rs:504` |  |
| `line.set_x1` | function | implemented | `crates/pine/src/natives/draw.rs:470` |  |
| `line.set_x2` | function | implemented | `crates/pine/src/natives/draw.rs:473` |  |
| `line.set_xloc` | function | implemented | `crates/pine/src/natives/draw.rs:490` |  |
| `line.set_xy1` | function | implemented | `crates/pine/src/natives/draw.rs:482` |  |
| `line.set_xy2` | function | implemented | `crates/pine/src/natives/draw.rs:486` |  |
| `line.set_y1` | function | implemented | `crates/pine/src/natives/draw.rs:476` |  |
| `line.set_y2` | function | implemented | `crates/pine/src/natives/draw.rs:479` |  |
| `line.all` | variable | implemented | `crates/pine/src/natives/draw.rs:541` |  |
| `line.style_arrow_both` | constant | implemented | `crates/pine/src/compile.rs:1201 (prefix)` |  |
| `line.style_arrow_left` | constant | implemented | `crates/pine/src/compile.rs:1201 (prefix)` |  |
| `line.style_arrow_right` | constant | implemented | `crates/pine/src/compile.rs:1201 (prefix)` |  |
| `line.style_dashed` | constant | implemented | `crates/pine/src/compile.rs:1201 (prefix)` |  |
| `line.style_dotted` | constant | implemented | `crates/pine/src/compile.rs:1201 (prefix)` |  |
| `line.style_solid` | constant | implemented | `crates/pine/src/compile.rs:1201 (prefix)` |  |

### label

41 implemented, 3 partial, 0 missing.

| Name | Kind | OpenTern status | Location | Notes |
|---|---|---|---|---|
| `label` | function | implemented | `crates/pine/src/natives/mod.rs:922` | Cast (identity). |
| `label.copy` | function | implemented | `crates/pine/src/natives/draw.rs:452` |  |
| `label.delete` | function | implemented | `crates/pine/src/natives/draw.rs:451` |  |
| `label.get_text` | function | implemented | `crates/pine/src/natives/draw.rs:444` |  |
| `label.get_x` | function | implemented | `crates/pine/src/natives/draw.rs:430` |  |
| `label.get_y` | function | implemented | `crates/pine/src/natives/draw.rs:437` |  |
| `label.new` | function | partial | `crates/pine/src/natives/draw.rs:366` | (x, y) and chart.point forms. `text_font_family`, `text_formatting`, `force_overlay` ignored. |
| `label.set_color` | function | implemented | `crates/pine/src/natives/draw.rs:404` |  |
| `label.set_point` | function | implemented | `crates/pine/src/natives/draw.rs:422` |  |
| `label.set_size` | function | implemented | `crates/pine/src/natives/draw.rs:413` |  |
| `label.set_style` | function | implemented | `crates/pine/src/natives/draw.rs:410` |  |
| `label.set_text` | function | implemented | `crates/pine/src/natives/draw.rs:401` |  |
| `label.set_text_font_family` | function | partial | `crates/pine/src/natives/draw.rs:837` | No-op: fonts, bold/italic and wrapping are not drawn. |
| `label.set_text_formatting` | function | partial | `crates/pine/src/natives/draw.rs:840` | No-op: fonts, bold/italic and wrapping are not drawn. |
| `label.set_textalign` | function | implemented | `crates/pine/src/natives/draw.rs:416` |  |
| `label.set_textcolor` | function | implemented | `crates/pine/src/natives/draw.rs:407` |  |
| `label.set_tooltip` | function | implemented | `crates/pine/src/natives/draw.rs:419` |  |
| `label.set_x` | function | implemented | `crates/pine/src/natives/draw.rs:384` |  |
| `label.set_xloc` | function | implemented | `crates/pine/src/natives/draw.rs:394` |  |
| `label.set_xy` | function | implemented | `crates/pine/src/natives/draw.rs:390` |  |
| `label.set_y` | function | implemented | `crates/pine/src/natives/draw.rs:387` |  |
| `label.set_yloc` | function | implemented | `crates/pine/src/natives/draw.rs:398` |  |
| `label.all` | variable | implemented | `crates/pine/src/natives/draw.rs:453` |  |
| `label.style_arrowdown` | constant | implemented | `crates/pine/src/compile.rs:1205 (prefix)` |  |
| `label.style_arrowup` | constant | implemented | `crates/pine/src/compile.rs:1205 (prefix)` |  |
| `label.style_circle` | constant | implemented | `crates/pine/src/compile.rs:1205 (prefix)` |  |
| `label.style_cross` | constant | implemented | `crates/pine/src/compile.rs:1205 (prefix)` |  |
| `label.style_diamond` | constant | implemented | `crates/pine/src/compile.rs:1205 (prefix)` |  |
| `label.style_flag` | constant | implemented | `crates/pine/src/compile.rs:1205 (prefix)` |  |
| `label.style_label_center` | constant | implemented | `crates/pine/src/compile.rs:1205 (prefix)` |  |
| `label.style_label_down` | constant | implemented | `crates/pine/src/compile.rs:1205 (prefix)` |  |
| `label.style_label_left` | constant | implemented | `crates/pine/src/compile.rs:1205 (prefix)` |  |
| `label.style_label_lower_left` | constant | implemented | `crates/pine/src/compile.rs:1205 (prefix)` |  |
| `label.style_label_lower_right` | constant | implemented | `crates/pine/src/compile.rs:1205 (prefix)` |  |
| `label.style_label_right` | constant | implemented | `crates/pine/src/compile.rs:1205 (prefix)` |  |
| `label.style_label_up` | constant | implemented | `crates/pine/src/compile.rs:1205 (prefix)` |  |
| `label.style_label_upper_left` | constant | implemented | `crates/pine/src/compile.rs:1205 (prefix)` |  |
| `label.style_label_upper_right` | constant | implemented | `crates/pine/src/compile.rs:1205 (prefix)` |  |
| `label.style_none` | constant | implemented | `crates/pine/src/compile.rs:1205 (prefix)` |  |
| `label.style_square` | constant | implemented | `crates/pine/src/compile.rs:1205 (prefix)` |  |
| `label.style_text_outline` | constant | implemented | `crates/pine/src/compile.rs:1205 (prefix)` |  |
| `label.style_triangledown` | constant | implemented | `crates/pine/src/compile.rs:1205 (prefix)` |  |
| `label.style_triangleup` | constant | implemented | `crates/pine/src/compile.rs:1205 (prefix)` |  |
| `label.style_xcross` | constant | implemented | `crates/pine/src/compile.rs:1205 (prefix)` |  |

### box

27 implemented, 4 partial, 0 missing.

| Name | Kind | OpenTern status | Location | Notes |
|---|---|---|---|---|
| `box` | function | implemented | `crates/pine/src/natives/mod.rs:922` | Cast (identity). |
| `box.copy` | function | implemented | `crates/pine/src/natives/draw.rs:642` |  |
| `box.delete` | function | implemented | `crates/pine/src/natives/draw.rs:641` |  |
| `box.get_bottom` | function | implemented | `crates/pine/src/natives/draw.rs:638` |  |
| `box.get_left` | function | implemented | `crates/pine/src/natives/draw.rs:635` |  |
| `box.get_right` | function | implemented | `crates/pine/src/natives/draw.rs:636` |  |
| `box.get_top` | function | implemented | `crates/pine/src/natives/draw.rs:637` |  |
| `box.new` | function | partial | `crates/pine/src/natives/draw.rs:543` | Coordinate and chart.point forms. `text_wrap`, `text_font_family`, `text_formatting`, `force_overlay` ignored. |
| `box.set_bgcolor` | function | implemented | `crates/pine/src/natives/draw.rs:587` |  |
| `box.set_border_color` | function | implemented | `crates/pine/src/natives/draw.rs:584` |  |
| `box.set_border_style` | function | implemented | `crates/pine/src/natives/draw.rs:593` |  |
| `box.set_border_width` | function | implemented | `crates/pine/src/natives/draw.rs:590` |  |
| `box.set_bottom` | function | implemented | `crates/pine/src/natives/draw.rs:573` |  |
| `box.set_bottom_right_point` | function | implemented | `crates/pine/src/natives/draw.rs:627` |  |
| `box.set_extend` | function | implemented | `crates/pine/src/natives/draw.rs:596` |  |
| `box.set_left` | function | implemented | `crates/pine/src/natives/draw.rs:564` |  |
| `box.set_lefttop` | function | implemented | `crates/pine/src/natives/draw.rs:576` |  |
| `box.set_right` | function | implemented | `crates/pine/src/natives/draw.rs:567` |  |
| `box.set_rightbottom` | function | implemented | `crates/pine/src/natives/draw.rs:580` |  |
| `box.set_text` | function | implemented | `crates/pine/src/natives/draw.rs:599` |  |
| `box.set_text_color` | function | implemented | `crates/pine/src/natives/draw.rs:602` |  |
| `box.set_text_font_family` | function | partial | `crates/pine/src/natives/draw.rs:843` | No-op: fonts, bold/italic and wrapping are not drawn. |
| `box.set_text_formatting` | function | partial | `crates/pine/src/natives/draw.rs:846` | No-op: fonts, bold/italic and wrapping are not drawn. |
| `box.set_text_halign` | function | implemented | `crates/pine/src/natives/draw.rs:608` |  |
| `box.set_text_size` | function | implemented | `crates/pine/src/natives/draw.rs:605` |  |
| `box.set_text_valign` | function | implemented | `crates/pine/src/natives/draw.rs:611` |  |
| `box.set_text_wrap` | function | partial | `crates/pine/src/natives/draw.rs:849` | No-op: fonts, bold/italic and wrapping are not drawn. |
| `box.set_top` | function | implemented | `crates/pine/src/natives/draw.rs:570` |  |
| `box.set_top_left_point` | function | implemented | `crates/pine/src/natives/draw.rs:619` |  |
| `box.set_xloc` | function | implemented | `crates/pine/src/natives/draw.rs:614` |  |
| `box.all` | variable | implemented | `crates/pine/src/natives/draw.rs:643` |  |

### table

20 implemented, 4 partial, 0 missing.

| Name | Kind | OpenTern status | Location | Notes |
|---|---|---|---|---|
| `table` | function | implemented | `crates/pine/src/natives/mod.rs:922` | Cast (identity). |
| `table.cell` | function | partial | `crates/pine/src/natives/draw.rs:679` | `text_font_family`, `text_formatting` ignored. |
| `table.cell_set_bgcolor` | function | implemented | `crates/pine/src/natives/draw.rs:726` |  |
| `table.cell_set_height` | function | implemented | `crates/pine/src/natives/draw.rs:751` |  |
| `table.cell_set_text` | function | implemented | `crates/pine/src/natives/draw.rs:716` |  |
| `table.cell_set_text_color` | function | implemented | `crates/pine/src/natives/draw.rs:721` |  |
| `table.cell_set_text_font_family` | function | partial | `crates/pine/src/natives/draw.rs:828` | No-op: fonts, bold/italic and wrapping are not drawn. |
| `table.cell_set_text_formatting` | function | partial | `crates/pine/src/natives/draw.rs:833` | No-op: fonts, bold/italic and wrapping are not drawn. |
| `table.cell_set_text_halign` | function | implemented | `crates/pine/src/natives/draw.rs:736` |  |
| `table.cell_set_text_size` | function | implemented | `crates/pine/src/natives/draw.rs:731` |  |
| `table.cell_set_text_valign` | function | implemented | `crates/pine/src/natives/draw.rs:741` |  |
| `table.cell_set_tooltip` | function | implemented | `crates/pine/src/natives/draw.rs:756` |  |
| `table.cell_set_width` | function | implemented | `crates/pine/src/natives/draw.rs:746` |  |
| `table.clear` | function | implemented | `crates/pine/src/natives/draw.rs:761` |  |
| `table.delete` | function | implemented | `crates/pine/src/natives/draw.rs:850` |  |
| `table.merge_cells` | function | implemented | `crates/pine/src/natives/draw.rs:779` |  |
| `table.new` | function | partial | `crates/pine/src/natives/draw.rs:646` | `force_overlay` ignored; up to 100×100 cells. |
| `table.set_bgcolor` | function | implemented | `crates/pine/src/natives/draw.rs:790` |  |
| `table.set_border_color` | function | implemented | `crates/pine/src/natives/draw.rs:802` |  |
| `table.set_border_width` | function | implemented | `crates/pine/src/natives/draw.rs:820` |  |
| `table.set_frame_color` | function | implemented | `crates/pine/src/natives/draw.rs:796` |  |
| `table.set_frame_width` | function | implemented | `crates/pine/src/natives/draw.rs:814` |  |
| `table.set_position` | function | implemented | `crates/pine/src/natives/draw.rs:808` |  |
| `table.all` | variable | implemented | `crates/pine/src/natives/draw.rs:853` |  |

### polyline

2 implemented, 1 partial, 0 missing.

| Name | Kind | OpenTern status | Location | Notes |
|---|---|---|---|---|
| `polyline.delete` | function | implemented | `crates/pine/src/natives/draw.rs:942` |  |
| `polyline.new` | function | partial | `crates/pine/src/natives/draw.rs:901` | `force_overlay` ignored; up to 10,000 points. |
| `polyline.all` | variable | implemented | `crates/pine/src/natives/draw.rs:945` |  |

### linefill

7 implemented, 0 partial, 0 missing.

| Name | Kind | OpenTern status | Location | Notes |
|---|---|---|---|---|
| `linefill` | function | implemented | `crates/pine/src/natives/mod.rs:922` | Cast (identity). |
| `linefill.delete` | function | implemented | `crates/pine/src/natives/draw.rs:895` |  |
| `linefill.get_line1` | function | implemented | `crates/pine/src/natives/draw.rs:877` |  |
| `linefill.get_line2` | function | implemented | `crates/pine/src/natives/draw.rs:886` |  |
| `linefill.new` | function | implemented | `crates/pine/src/natives/draw.rs:855` |  |
| `linefill.set_color` | function | implemented | `crates/pine/src/natives/draw.rs:869` |  |
| `linefill.all` | variable | implemented | `crates/pine/src/natives/draw.rs:898` |  |

### ticker

2 implemented, 3 partial, 4 missing.

| Name | Kind | OpenTern status | Location | Notes |
|---|---|---|---|---|
| `ticker.heikinashi` | function | implemented | `crates/pine/src/natives/mod.rs:836` | Marks the symbol; `request.security` builds HA bars from the feed. |
| `ticker.inherit` | function | partial | `crates/pine/src/natives/mod.rs:821` | Returns `symbol` unchanged; modifiers of `from_tickerid` are not carried. |
| `ticker.kagi` | function | missing | — | Non-standard chart bars not built. |
| `ticker.linebreak` | function | missing | — | Non-standard chart bars not built. |
| `ticker.modify` | function | partial | `crates/pine/src/natives/mod.rs:810` | Stub: returns the tickerid unchanged. |
| `ticker.new` | function | partial | `crates/pine/src/natives/mod.rs:793` | Builds "prefix:ticker" only; `session`, `adjustment`, `backadjustment`, `settlement_as_close` dropped. |
| `ticker.pointfigure` | function | missing | — | Non-standard chart bars not built. |
| `ticker.renko` | function | missing | — | Non-standard chart bars not built. |
| `ticker.standard` | function | implemented | `crates/pine/src/natives/mod.rs:805` | Strips the Heikin Ashi marker. |

### Time functions and variables

20 implemented, 2 partial, 0 missing.

| Name | Kind | OpenTern status | Location | Notes |
|---|---|---|---|---|
| `dayofmonth` | function | implemented | `crates/pine/src/natives/mod.rs:644` |  |
| `hour` | function | implemented | `crates/pine/src/natives/mod.rs:656` |  |
| `minute` | function | implemented | `crates/pine/src/natives/mod.rs:660` |  |
| `month` | function | implemented | `crates/pine/src/natives/mod.rs:640` |  |
| `second` | function | implemented | `crates/pine/src/natives/mod.rs:664` |  |
| `time` | function | partial | `crates/pine/src/natives/mod.rs:668` | Params `timeframe, session, timezone, bars_back`. `timeframe_bars_back` is missing (named use is a compile error). Overload `(timeframe, session, bars_back, …)` is not recognised: a positional third int is read as the timezone. |
| `time_close` | function | partial | `crates/pine/src/natives/mod.rs:672` | Params `timeframe, session, timezone, bars_back`. `timeframe_bars_back` is missing (named use is a compile error). Overload `(timeframe, session, bars_back, …)` is not recognised: a positional third int is read as the timezone. |
| `timestamp` | function | implemented | `crates/pine/src/natives/mod.rs:363` | Date strings (ISO, RFC-2822 style, "Feb 01 2024 …"), components, timezone. |
| `weekofyear` | function | implemented | `crates/pine/src/natives/mod.rs:652` | ISO-8601 week number. |
| `year` | function | implemented | `crates/pine/src/natives/mod.rs:636` |  |
| `dayofmonth` | variable | implemented | `crates/pine/src/natives/mod.rs:644` |  |
| `hour` | variable | implemented | `crates/pine/src/natives/mod.rs:656` |  |
| `last_bar_time` | variable | implemented | `crates/pine/src/natives/mod.rs:684` |  |
| `minute` | variable | implemented | `crates/pine/src/natives/mod.rs:660` |  |
| `month` | variable | implemented | `crates/pine/src/natives/mod.rs:640` |  |
| `second` | variable | implemented | `crates/pine/src/natives/mod.rs:664` |  |
| `time` | variable | implemented | `crates/pine/src/compile.rs:60` | Bar open time (`Field::Time`). |
| `time_close` | variable | implemented | `crates/pine/src/compile.rs:61` | Bar close time (`Field::TimeClose`). |
| `time_tradingday` | variable | implemented | `crates/pine/src/natives/mod.rs:677` | 00:00 UTC of the trading day (`run::day_of`). |
| `timenow` | variable | implemented | `crates/pine/src/natives/mod.rs:676` | System clock. |
| `weekofyear` | variable | implemented | `crates/pine/src/natives/mod.rs:652` | ISO-8601 week number. |
| `year` | variable | implemented | `crates/pine/src/natives/mod.rs:636` |  |

### dayofweek

9 implemented, 0 partial, 0 missing.

| Name | Kind | OpenTern status | Location | Notes |
|---|---|---|---|---|
| `dayofweek` | function | implemented | `crates/pine/src/natives/mod.rs:648` |  |
| `dayofweek` | variable | implemented | `crates/pine/src/natives/mod.rs:648` |  |
| `dayofweek.friday` | constant | implemented | `crates/pine/src/compile.rs:1183` |  |
| `dayofweek.monday` | constant | implemented | `crates/pine/src/compile.rs:1179` |  |
| `dayofweek.saturday` | constant | implemented | `crates/pine/src/compile.rs:1184` |  |
| `dayofweek.sunday` | constant | implemented | `crates/pine/src/compile.rs:1178` |  |
| `dayofweek.thursday` | constant | implemented | `crates/pine/src/compile.rs:1182` |  |
| `dayofweek.tuesday` | constant | implemented | `crates/pine/src/compile.rs:1180` |  |
| `dayofweek.wednesday` | constant | implemented | `crates/pine/src/compile.rs:1181` |  |

### alert / alertcondition

1 implemented, 4 partial, 0 missing.

| Name | Kind | OpenTern status | Location | Notes |
|---|---|---|---|---|
| `alert` | function | partial | `crates/pine/src/natives/mod.rs:347` | Recorded per bar (`G::alerts`); host fires them (watcher.rs:349, alerts.rs:581) but ignores `freq`: the user's alert setting decides. |
| `alertcondition` | function | implemented | `crates/pine/src/compile.rs:3943` | `{{close}}`, `{{open}}`, `{{high}}`, `{{low}}`, `{{volume}}`, `{{ticker}}`, `{{exchange}}`, `{{interval}}`, `{{time}}`, `{{timenow}}`, `{{syminfo.currency}}`, `{{plot_N}}`, `{{plot("title")}}` placeholders (natives/mod.rs:1155). |
| `alert.freq_all` | constant | partial | `crates/pine/src/compile.rs:1212 (prefix)` | Passed to `alert()`, but the host ignores the per-call frequency. |
| `alert.freq_once_per_bar` | constant | partial | `crates/pine/src/natives/mod.rs:349` | Passed to `alert()`, but the host ignores the per-call frequency. |
| `alert.freq_once_per_bar_close` | constant | partial | `crates/pine/src/compile.rs:1212 (prefix)` | Passed to `alert()`, but the host ignores the per-call frequency. |

### log

3 implemented, 0 partial, 0 missing.

| Name | Kind | OpenTern status | Location | Notes |
|---|---|---|---|---|
| `log.error` | function | implemented | `crates/pine/src/natives/mod.rs:346` | Message or format string + args; shown in the script's log (pine_host.rs:435). |
| `log.info` | function | implemented | `crates/pine/src/natives/mod.rs:344` | Message or format string + args; shown in the script's log (pine_host.rs:435). |
| `log.warning` | function | implemented | `crates/pine/src/natives/mod.rs:345` | Message or format string + args; shown in the script's log (pine_host.rs:435). |

### runtime

1 implemented, 0 partial, 3 missing.

| Name | Kind | OpenTern status | Location | Notes |
|---|---|---|---|---|
| `runtime.error` | function | implemented | `crates/pine/src/natives/mod.rs:341` |  |
| `runtime.calculation.mode` | variable | missing | — | No chart/alert execution-mode distinction exposed. |
| `runtime.calculation.mode.alert` | constant | missing | — | Not defined. |
| `runtime.calculation.mode.chart` | constant | missing | — | Not defined. |

### Plot outputs (plot*, hline, fill, bgcolor, barcolor, plot.*, hline.*)

27 implemented, 0 partial, 0 missing.

| Name | Kind | OpenTern status | Location | Notes |
|---|---|---|---|---|
| `barcolor` | function | implemented | `crates/pine/src/compile.rs:4671` | All params (+ v4 `transp`). |
| `bgcolor` | function | implemented | `crates/pine/src/compile.rs:4671` | All params (+ v4 `transp`). |
| `fill` | function | implemented | `crates/pine/src/compile.rs:4890` | Plot/hline fills and gradient form. Gradient form does not accept `show_last`. |
| `hline` | function | implemented | `crates/pine/src/compile.rs:4824` | Price must be const/input. `display` only switches it on or off. |
| `plot` | function | implemented | `crates/pine/src/compile.rs:4357` | All 16 params (+ v4 `transp`). `linewidth`, `style`, `offset` etc. must be const/input (series not allowed). All `plot.style_*` rendered. |
| `plotarrow` | function | implemented | `crates/pine/src/compile.rs:4594` | All params. |
| `plotbar` | function | implemented | `crates/pine/src/compile.rs:4730` | All params. |
| `plotcandle` | function | implemented | `crates/pine/src/compile.rs:4730` | All params. |
| `plotchar` | function | implemented | `crates/pine/src/compile.rs:4489` | All params (+ v4 `transp`). |
| `plotshape` | function | implemented | `crates/pine/src/compile.rs:4489` | All params (+ v4 `transp`). |
| `hline.style_dashed` | constant | implemented | `crates/pine/src/compile.rs:4870` |  |
| `hline.style_dotted` | constant | implemented | `crates/pine/src/compile.rs:4870` |  |
| `hline.style_solid` | constant | implemented | `crates/pine/src/compile.rs:4870` |  |
| `plot.linestyle_dashed` | constant | implemented | `crates/pine/src/compile.rs:1000` |  |
| `plot.linestyle_dotted` | constant | implemented | `crates/pine/src/compile.rs:1001` |  |
| `plot.linestyle_solid` | constant | implemented | `crates/pine/src/compile.rs:1194 (prefix)` |  |
| `plot.style_area` | constant | implemented | `crates/pine/src/compile.rs:946` |  |
| `plot.style_areabr` | constant | implemented | `crates/pine/src/compile.rs:946` |  |
| `plot.style_circles` | constant | implemented | `crates/pine/src/compile.rs:946` |  |
| `plot.style_columns` | constant | implemented | `crates/pine/src/compile.rs:946` |  |
| `plot.style_cross` | constant | implemented | `crates/pine/src/compile.rs:946` |  |
| `plot.style_histogram` | constant | implemented | `crates/pine/src/compile.rs:946` |  |
| `plot.style_line` | constant | implemented | `crates/pine/src/compile.rs:946` |  |
| `plot.style_linebr` | constant | implemented | `crates/pine/src/compile.rs:946` |  |
| `plot.style_stepline` | constant | implemented | `crates/pine/src/compile.rs:946` |  |
| `plot.style_stepline_diamond` | constant | implemented | `crates/pine/src/compile.rs:946` |  |
| `plot.style_steplinebr` | constant | implemented | `crates/pine/src/compile.rs:946` |  |

### Declarations (indicator, strategy, library)

1 implemented, 2 partial, 0 missing.

| Name | Kind | OpenTern status | Location | Notes |
|---|---|---|---|---|
| `indicator` | function | partial | `crates/pine/src/compile.rs:3977` | See parameter table: `scale`, `max_bars_back`, `explicit_plot_zorder`, `calc_bars_count`, `dynamic_requests`, `behind_chart` ignored. |
| `library` | function | implemented | `crates/pine/src/compile.rs:3977` | `title`, `overlay`; `dynamic_requests` ignored. Imports resolve against libraries in the scripts folder and bundled TradingView/ta, TradingView/RelativeValue (libs.rs). |
| `strategy` | function | partial | `crates/pine/src/compile.rs:3977` | See parameter table: `calc_on_every_history_tick` missing; `currency`, `risk_free_rate`, `use_bar_magnifier`, `fill_orders_on_standard_ohlc`, `scale`, … ignored. |

#### indicator() parameters

Status here: implemented, ignored (accepted, no effect) or missing (compile error).

| Parameter | Status | Notes |
|---|---|---|
| `title` | implemented | Required. |
| `shorttitle` | implemented |  |
| `overlay` | implemented |  |
| `format` | implemented | price/mintick→price, volume, percent; inherit = default. |
| `precision` | implemented | 0–16. |
| `scale` | ignored | Stored in props; never read. |
| `max_bars_back` | ignored | History buffers are sized by the compiler. |
| `timeframe` | implemented | Runs the whole script on another timeframe. |
| `timeframe_gaps` | implemented |  |
| `explicit_plot_zorder` | ignored | In `IGNORED_ARGS`. |
| `max_lines_count` | implemented | Clamped 1–500. |
| `max_labels_count` | implemented | Clamped 1–500. |
| `max_boxes_count` | implemented | Clamped 1–500. |
| `calc_bars_count` | ignored | In `IGNORED_ARGS`; every loaded bar is calculated. |
| `max_polylines_count` | implemented | Clamped 1–100. |
| `dynamic_requests` | ignored | Requests are always dynamic (in loops, branches, functions). |
| `behind_chart` | ignored | In `IGNORED_ARGS`. |

#### strategy() parameters

Status here: implemented, ignored (accepted, no effect) or missing (compile error).

| Parameter | Status | Notes |
|---|---|---|
| `title` | implemented |  |
| `shorttitle` | implemented |  |
| `overlay` | implemented |  |
| `format` | implemented |  |
| `precision` | implemented |  |
| `scale` | ignored |  |
| `pyramiding` | implemented | engine/src/broker.rs:146 |
| `calc_on_order_fills` | implemented | Intrabar recalculation after fills (run.rs:1883). |
| `calc_on_every_tick` | implemented | run.rs:1817 |
| `max_bars_back` | ignored |  |
| `backtest_fill_limits_assumption` | implemented | broker.rs:167 |
| `default_qty_type` | implemented | fixed/cash/percent_of_equity. |
| `default_qty_value` | implemented |  |
| `initial_capital` | implemented |  |
| `currency` | ignored | Stored; no conversion, account currency = symbol currency. |
| `slippage` | implemented | Ticks. |
| `commission_type` | implemented | percent, cash_per_contract, cash_per_order. |
| `commission_value` | implemented |  |
| `process_orders_on_close` | implemented |  |
| `close_entries_rule` | implemented | FIFO/ANY. |
| `margin_long` | implemented | Default 100 in v6, 0 in v5; liquidation simulated. |
| `margin_short` | implemented |  |
| `explicit_plot_zorder` | ignored |  |
| `max_lines_count` | implemented |  |
| `max_labels_count` | implemented |  |
| `max_boxes_count` | implemented |  |
| `calc_bars_count` | ignored |  |
| `risk_free_rate` | ignored | Stored; Sharpe/Sortino computed without it (engine/src/report.rs:258). |
| `use_bar_magnifier` | ignored | Logs a note that the bar magnifier is not simulated (run.rs:1535). |
| `fill_orders_on_standard_ohlc` | ignored | Stored; never read. |
| `max_polylines_count` | implemented |  |
| `dynamic_requests` | ignored |  |
| `behind_chart` | ignored |  |
| `calc_on_every_history_tick` | missing | Not in the parameter list (compile.rs:3987): a named use is a compile error. |

#### library() parameters

Status here: implemented, ignored (accepted, no effect) or missing (compile error).

| Parameter | Status | Notes |
|---|---|---|
| `title` | implemented |  |
| `overlay` | implemented |  |
| `dynamic_requests` | ignored |  |

### display

6 implemented, 1 partial, 0 missing.

| Name | Kind | OpenTern status | Location | Notes |
|---|---|---|---|---|
| `display.all` | constant | implemented | `crates/series/src/study.rs:360` |  |
| `display.data_window` | constant | implemented | `crates/series/src/study.rs:360` |  |
| `display.none` | constant | implemented | `crates/series/src/study.rs:360` |  |
| `display.pane` | constant | implemented | `crates/series/src/study.rs:360` |  |
| `display.pine_screener` | constant | partial | `crates/pine/src/compile.rs:1198 (prefix)` | Accepted as a plain string, not a display mask (no Pine Screener); arithmetic with other display values fails. |
| `display.price_scale` | constant | implemented | `crates/series/src/study.rs:360` |  |
| `display.status_line` | constant | implemented | `crates/series/src/study.rs:360` |  |

### location

5 implemented, 0 partial, 0 missing.

| Name | Kind | OpenTern status | Location | Notes |
|---|---|---|---|---|
| `location.abovebar` | constant | implemented | `crates/pine/src/compile.rs:1196 (prefix)` |  |
| `location.absolute` | constant | implemented | `crates/pine/src/compile.rs:984` |  |
| `location.belowbar` | constant | implemented | `crates/pine/src/compile.rs:981` |  |
| `location.bottom` | constant | implemented | `crates/pine/src/compile.rs:983` |  |
| `location.top` | constant | implemented | `crates/pine/src/compile.rs:982` |  |

### shape

12 implemented, 0 partial, 0 missing.

| Name | Kind | OpenTern status | Location | Notes |
|---|---|---|---|---|
| `shape.arrowdown` | constant | implemented | `crates/pine/src/compile.rs:970` |  |
| `shape.arrowup` | constant | implemented | `crates/pine/src/compile.rs:969` |  |
| `shape.circle` | constant | implemented | `crates/pine/src/compile.rs:968` |  |
| `shape.cross` | constant | implemented | `crates/pine/src/compile.rs:964` |  |
| `shape.diamond` | constant | implemented | `crates/pine/src/compile.rs:974` |  |
| `shape.flag` | constant | implemented | `crates/pine/src/compile.rs:967` |  |
| `shape.labeldown` | constant | implemented | `crates/pine/src/compile.rs:972` |  |
| `shape.labelup` | constant | implemented | `crates/pine/src/compile.rs:971` |  |
| `shape.square` | constant | implemented | `crates/pine/src/compile.rs:973` |  |
| `shape.triangledown` | constant | implemented | `crates/pine/src/compile.rs:966` |  |
| `shape.triangleup` | constant | implemented | `crates/pine/src/compile.rs:965` |  |
| `shape.xcross` | constant | implemented | `crates/pine/src/compile.rs:1195 (prefix)` |  |

### size

6 implemented, 0 partial, 0 missing.

| Name | Kind | OpenTern status | Location | Notes |
|---|---|---|---|---|
| `size.auto` | constant | implemented | `crates/pine/src/compile.rs:1197 (prefix)` |  |
| `size.huge` | constant | implemented | `crates/pine/src/compile.rs:4484` |  |
| `size.large` | constant | implemented | `crates/pine/src/compile.rs:4483` |  |
| `size.normal` | constant | implemented | `crates/pine/src/compile.rs:4482` |  |
| `size.small` | constant | implemented | `crates/pine/src/compile.rs:4481` |  |
| `size.tiny` | constant | implemented | `crates/pine/src/compile.rs:4480` |  |

### position

9 implemented, 0 partial, 0 missing.

| Name | Kind | OpenTern status | Location | Notes |
|---|---|---|---|---|
| `position.bottom_center` | constant | implemented | `crates/pine/src/compile.rs:1206 (prefix)` |  |
| `position.bottom_left` | constant | implemented | `crates/pine/src/compile.rs:1206 (prefix)` |  |
| `position.bottom_right` | constant | implemented | `crates/pine/src/compile.rs:1206 (prefix)` |  |
| `position.middle_center` | constant | implemented | `crates/pine/src/compile.rs:1206 (prefix)` |  |
| `position.middle_left` | constant | implemented | `crates/pine/src/compile.rs:1206 (prefix)` |  |
| `position.middle_right` | constant | implemented | `crates/pine/src/compile.rs:1206 (prefix)` |  |
| `position.top_center` | constant | implemented | `crates/pine/src/compile.rs:1206 (prefix)` |  |
| `position.top_left` | constant | implemented | `crates/pine/src/compile.rs:1206 (prefix)` |  |
| `position.top_right` | constant | implemented | `crates/pine/src/compile.rs:1206 (prefix)` |  |

### text

5 implemented, 5 partial, 0 missing.

| Name | Kind | OpenTern status | Location | Notes |
|---|---|---|---|---|
| `text.align_bottom` | constant | implemented | `crates/pine/src/compile.rs:1207 (prefix)` |  |
| `text.align_center` | constant | implemented | `crates/pine/src/compile.rs:1207 (prefix)` |  |
| `text.align_left` | constant | implemented | `crates/pine/src/compile.rs:1207 (prefix)` |  |
| `text.align_right` | constant | implemented | `crates/pine/src/compile.rs:1207 (prefix)` |  |
| `text.align_top` | constant | implemented | `crates/pine/src/compile.rs:1207 (prefix)` |  |
| `text.format_bold` | constant | partial | `crates/pine/src/compile.rs:1209 (prefix)` | Accepted; bold/italic not drawn. |
| `text.format_italic` | constant | partial | `crates/pine/src/compile.rs:1209 (prefix)` | Accepted; bold/italic not drawn. |
| `text.format_none` | constant | partial | `crates/pine/src/compile.rs:1209 (prefix)` | Accepted; bold/italic not drawn. |
| `text.wrap_auto` | constant | partial | `crates/pine/src/compile.rs:1208 (prefix)` | Accepted; text wrapping not drawn. |
| `text.wrap_none` | constant | partial | `crates/pine/src/compile.rs:1208 (prefix)` | Accepted; text wrapping not drawn. |

### font

0 implemented, 2 partial, 0 missing.

| Name | Kind | OpenTern status | Location | Notes |
|---|---|---|---|---|
| `font.family_default` | constant | partial | `crates/pine/src/compile.rs:1210 (prefix)` | Accepted; font family not switched. |
| `font.family_monospace` | constant | partial | `crates/pine/src/compile.rs:1210 (prefix)` | Accepted; font family not switched. |

### xloc

2 implemented, 0 partial, 0 missing.

| Name | Kind | OpenTern status | Location | Notes |
|---|---|---|---|---|
| `xloc.bar_index` | constant | implemented | `crates/pine/src/compile.rs:1203 (prefix)` |  |
| `xloc.bar_time` | constant | implemented | `crates/pine/src/natives/draw.rs:74` |  |

### yloc

3 implemented, 0 partial, 0 missing.

| Name | Kind | OpenTern status | Location | Notes |
|---|---|---|---|---|
| `yloc.abovebar` | constant | implemented | `crates/pine/src/compile.rs:1204 (prefix)` |  |
| `yloc.belowbar` | constant | implemented | `crates/pine/src/compile.rs:1204 (prefix)` |  |
| `yloc.price` | constant | implemented | `crates/pine/src/compile.rs:1204 (prefix)` |  |

### extend

4 implemented, 0 partial, 0 missing.

| Name | Kind | OpenTern status | Location | Notes |
|---|---|---|---|---|
| `extend.both` | constant | implemented | `crates/pine/src/compile.rs:1202 (prefix)` |  |
| `extend.left` | constant | implemented | `crates/pine/src/compile.rs:1202 (prefix)` |  |
| `extend.none` | constant | implemented | `crates/pine/src/compile.rs:1202 (prefix)` |  |
| `extend.right` | constant | implemented | `crates/pine/src/compile.rs:1202 (prefix)` |  |

### order

2 implemented, 0 partial, 0 missing.

| Name | Kind | OpenTern status | Location | Notes |
|---|---|---|---|---|
| `order.ascending` | constant | implemented | `crates/pine/src/compile.rs:1189` |  |
| `order.descending` | constant | implemented | `crates/pine/src/compile.rs:1190` |  |

### currency

0 implemented, 56 partial, 0 missing.

| Name | Kind | OpenTern status | Location | Notes |
|---|---|---|---|---|
| `currency.AED` | constant | partial | `crates/pine/src/compile.rs:1211 (prefix)` | Accepted as a string; only `request.currency_rate` reads it (same-currency check). No conversions. |
| `currency.ARS` | constant | partial | `crates/pine/src/compile.rs:1211 (prefix)` | Accepted as a string; only `request.currency_rate` reads it (same-currency check). No conversions. |
| `currency.AUD` | constant | partial | `crates/pine/src/compile.rs:1211 (prefix)` | Accepted as a string; only `request.currency_rate` reads it (same-currency check). No conversions. |
| `currency.BDT` | constant | partial | `crates/pine/src/compile.rs:1211 (prefix)` | Accepted as a string; only `request.currency_rate` reads it (same-currency check). No conversions. |
| `currency.BHD` | constant | partial | `crates/pine/src/compile.rs:1211 (prefix)` | Accepted as a string; only `request.currency_rate` reads it (same-currency check). No conversions. |
| `currency.BRL` | constant | partial | `crates/pine/src/compile.rs:1211 (prefix)` | Accepted as a string; only `request.currency_rate` reads it (same-currency check). No conversions. |
| `currency.BTC` | constant | partial | `crates/pine/src/compile.rs:1211 (prefix)` | Accepted as a string; only `request.currency_rate` reads it (same-currency check). No conversions. |
| `currency.CAD` | constant | partial | `crates/pine/src/compile.rs:1211 (prefix)` | Accepted as a string; only `request.currency_rate` reads it (same-currency check). No conversions. |
| `currency.CHF` | constant | partial | `crates/pine/src/compile.rs:1211 (prefix)` | Accepted as a string; only `request.currency_rate` reads it (same-currency check). No conversions. |
| `currency.CLP` | constant | partial | `crates/pine/src/compile.rs:1211 (prefix)` | Accepted as a string; only `request.currency_rate` reads it (same-currency check). No conversions. |
| `currency.CNY` | constant | partial | `crates/pine/src/compile.rs:1211 (prefix)` | Accepted as a string; only `request.currency_rate` reads it (same-currency check). No conversions. |
| `currency.COP` | constant | partial | `crates/pine/src/compile.rs:1211 (prefix)` | Accepted as a string; only `request.currency_rate` reads it (same-currency check). No conversions. |
| `currency.CZK` | constant | partial | `crates/pine/src/compile.rs:1211 (prefix)` | Accepted as a string; only `request.currency_rate` reads it (same-currency check). No conversions. |
| `currency.DKK` | constant | partial | `crates/pine/src/compile.rs:1211 (prefix)` | Accepted as a string; only `request.currency_rate` reads it (same-currency check). No conversions. |
| `currency.EGP` | constant | partial | `crates/pine/src/compile.rs:1211 (prefix)` | Accepted as a string; only `request.currency_rate` reads it (same-currency check). No conversions. |
| `currency.ETH` | constant | partial | `crates/pine/src/compile.rs:1211 (prefix)` | Accepted as a string; only `request.currency_rate` reads it (same-currency check). No conversions. |
| `currency.EUR` | constant | partial | `crates/pine/src/compile.rs:1211 (prefix)` | Accepted as a string; only `request.currency_rate` reads it (same-currency check). No conversions. |
| `currency.GBP` | constant | partial | `crates/pine/src/compile.rs:1211 (prefix)` | Accepted as a string; only `request.currency_rate` reads it (same-currency check). No conversions. |
| `currency.HKD` | constant | partial | `crates/pine/src/compile.rs:1211 (prefix)` | Accepted as a string; only `request.currency_rate` reads it (same-currency check). No conversions. |
| `currency.HUF` | constant | partial | `crates/pine/src/compile.rs:1211 (prefix)` | Accepted as a string; only `request.currency_rate` reads it (same-currency check). No conversions. |
| `currency.IDR` | constant | partial | `crates/pine/src/compile.rs:1211 (prefix)` | Accepted as a string; only `request.currency_rate` reads it (same-currency check). No conversions. |
| `currency.ILS` | constant | partial | `crates/pine/src/compile.rs:1211 (prefix)` | Accepted as a string; only `request.currency_rate` reads it (same-currency check). No conversions. |
| `currency.INR` | constant | partial | `crates/pine/src/compile.rs:1211 (prefix)` | Accepted as a string; only `request.currency_rate` reads it (same-currency check). No conversions. |
| `currency.ISK` | constant | partial | `crates/pine/src/compile.rs:1211 (prefix)` | Accepted as a string; only `request.currency_rate` reads it (same-currency check). No conversions. |
| `currency.JPY` | constant | partial | `crates/pine/src/compile.rs:1211 (prefix)` | Accepted as a string; only `request.currency_rate` reads it (same-currency check). No conversions. |
| `currency.KES` | constant | partial | `crates/pine/src/compile.rs:1211 (prefix)` | Accepted as a string; only `request.currency_rate` reads it (same-currency check). No conversions. |
| `currency.KRW` | constant | partial | `crates/pine/src/compile.rs:1211 (prefix)` | Accepted as a string; only `request.currency_rate` reads it (same-currency check). No conversions. |
| `currency.KWD` | constant | partial | `crates/pine/src/compile.rs:1211 (prefix)` | Accepted as a string; only `request.currency_rate` reads it (same-currency check). No conversions. |
| `currency.LKR` | constant | partial | `crates/pine/src/compile.rs:1211 (prefix)` | Accepted as a string; only `request.currency_rate` reads it (same-currency check). No conversions. |
| `currency.MAD` | constant | partial | `crates/pine/src/compile.rs:1211 (prefix)` | Accepted as a string; only `request.currency_rate` reads it (same-currency check). No conversions. |
| `currency.MXN` | constant | partial | `crates/pine/src/compile.rs:1211 (prefix)` | Accepted as a string; only `request.currency_rate` reads it (same-currency check). No conversions. |
| `currency.MYR` | constant | partial | `crates/pine/src/compile.rs:1211 (prefix)` | Accepted as a string; only `request.currency_rate` reads it (same-currency check). No conversions. |
| `currency.NGN` | constant | partial | `crates/pine/src/compile.rs:1211 (prefix)` | Accepted as a string; only `request.currency_rate` reads it (same-currency check). No conversions. |
| `currency.NOK` | constant | partial | `crates/pine/src/compile.rs:1211 (prefix)` | Accepted as a string; only `request.currency_rate` reads it (same-currency check). No conversions. |
| `currency.NONE` | constant | partial | `crates/pine/src/compile.rs:1211 (prefix)` | Accepted as a string; only `request.currency_rate` reads it (same-currency check). No conversions. |
| `currency.NZD` | constant | partial | `crates/pine/src/compile.rs:1211 (prefix)` | Accepted as a string; only `request.currency_rate` reads it (same-currency check). No conversions. |
| `currency.PEN` | constant | partial | `crates/pine/src/compile.rs:1211 (prefix)` | Accepted as a string; only `request.currency_rate` reads it (same-currency check). No conversions. |
| `currency.PHP` | constant | partial | `crates/pine/src/compile.rs:1211 (prefix)` | Accepted as a string; only `request.currency_rate` reads it (same-currency check). No conversions. |
| `currency.PKR` | constant | partial | `crates/pine/src/compile.rs:1211 (prefix)` | Accepted as a string; only `request.currency_rate` reads it (same-currency check). No conversions. |
| `currency.PLN` | constant | partial | `crates/pine/src/compile.rs:1211 (prefix)` | Accepted as a string; only `request.currency_rate` reads it (same-currency check). No conversions. |
| `currency.QAR` | constant | partial | `crates/pine/src/compile.rs:1211 (prefix)` | Accepted as a string; only `request.currency_rate` reads it (same-currency check). No conversions. |
| `currency.RON` | constant | partial | `crates/pine/src/compile.rs:1211 (prefix)` | Accepted as a string; only `request.currency_rate` reads it (same-currency check). No conversions. |
| `currency.RSD` | constant | partial | `crates/pine/src/compile.rs:1211 (prefix)` | Accepted as a string; only `request.currency_rate` reads it (same-currency check). No conversions. |
| `currency.RUB` | constant | partial | `crates/pine/src/compile.rs:1211 (prefix)` | Accepted as a string; only `request.currency_rate` reads it (same-currency check). No conversions. |
| `currency.SAR` | constant | partial | `crates/pine/src/compile.rs:1211 (prefix)` | Accepted as a string; only `request.currency_rate` reads it (same-currency check). No conversions. |
| `currency.SEK` | constant | partial | `crates/pine/src/compile.rs:1211 (prefix)` | Accepted as a string; only `request.currency_rate` reads it (same-currency check). No conversions. |
| `currency.SGD` | constant | partial | `crates/pine/src/compile.rs:1211 (prefix)` | Accepted as a string; only `request.currency_rate` reads it (same-currency check). No conversions. |
| `currency.THB` | constant | partial | `crates/pine/src/compile.rs:1211 (prefix)` | Accepted as a string; only `request.currency_rate` reads it (same-currency check). No conversions. |
| `currency.TND` | constant | partial | `crates/pine/src/compile.rs:1211 (prefix)` | Accepted as a string; only `request.currency_rate` reads it (same-currency check). No conversions. |
| `currency.TRY` | constant | partial | `crates/pine/src/compile.rs:1211 (prefix)` | Accepted as a string; only `request.currency_rate` reads it (same-currency check). No conversions. |
| `currency.TWD` | constant | partial | `crates/pine/src/compile.rs:1211 (prefix)` | Accepted as a string; only `request.currency_rate` reads it (same-currency check). No conversions. |
| `currency.USD` | constant | partial | `crates/pine/src/compile.rs:1211 (prefix)` | Accepted as a string; only `request.currency_rate` reads it (same-currency check). No conversions. |
| `currency.USDT` | constant | partial | `crates/pine/src/compile.rs:1211 (prefix)` | Accepted as a string; only `request.currency_rate` reads it (same-currency check). No conversions. |
| `currency.VES` | constant | partial | `crates/pine/src/compile.rs:1211 (prefix)` | Accepted as a string; only `request.currency_rate` reads it (same-currency check). No conversions. |
| `currency.VND` | constant | partial | `crates/pine/src/compile.rs:1211 (prefix)` | Accepted as a string; only `request.currency_rate` reads it (same-currency check). No conversions. |
| `currency.ZAR` | constant | partial | `crates/pine/src/compile.rs:1211 (prefix)` | Accepted as a string; only `request.currency_rate` reads it (same-currency check). No conversions. |

### scale

0 implemented, 3 partial, 0 missing.

| Name | Kind | OpenTern status | Location | Notes |
|---|---|---|---|---|
| `scale.left` | constant | partial | `crates/pine/src/compile.rs:1218 (prefix)` | Accepted; `indicator(scale=…)` ignored. |
| `scale.none` | constant | partial | `crates/pine/src/compile.rs:1218 (prefix)` | Accepted; `indicator(scale=…)` ignored. |
| `scale.right` | constant | partial | `crates/pine/src/compile.rs:1218 (prefix)` | Accepted; `indicator(scale=…)` ignored. |

### format

5 implemented, 0 partial, 0 missing.

| Name | Kind | OpenTern status | Location | Notes |
|---|---|---|---|---|
| `format.inherit` | constant | implemented | `crates/pine/src/value.rs:238` |  |
| `format.mintick` | constant | implemented | `crates/pine/src/compile.rs:991` |  |
| `format.percent` | constant | implemented | `crates/pine/src/compile.rs:992` |  |
| `format.price` | constant | implemented | `crates/pine/src/compile.rs:991` |  |
| `format.volume` | constant | implemented | `crates/pine/src/compile.rs:993` |  |

### adjustment

0 implemented, 3 partial, 0 missing.

| Name | Kind | OpenTern status | Location | Notes |
|---|---|---|---|---|
| `adjustment.dividends` | constant | partial | `crates/pine/src/compile.rs:1216 (prefix)` | Accepted; `ticker.new/modify` drop it and the host serves no adjusted/unadjusted variants. |
| `adjustment.none` | constant | partial | `crates/pine/src/compile.rs:1216 (prefix)` | Accepted; `ticker.new/modify` drop it and the host serves no adjusted/unadjusted variants. |
| `adjustment.splits` | constant | partial | `crates/pine/src/compile.rs:1216 (prefix)` | Accepted; `ticker.new/modify` drop it and the host serves no adjusted/unadjusted variants. |

### backadjustment

0 implemented, 3 partial, 0 missing.

| Name | Kind | OpenTern status | Location | Notes |
|---|---|---|---|---|
| `backadjustment.inherit` | constant | partial | `crates/pine/src/compile.rs:1220 (prefix)` | Accepted; no back-adjusted futures from the host. |
| `backadjustment.off` | constant | partial | `crates/pine/src/compile.rs:1220 (prefix)` | Accepted; no back-adjusted futures from the host. |
| `backadjustment.on` | constant | partial | `crates/pine/src/compile.rs:1220 (prefix)` | Accepted; no back-adjusted futures from the host. |

### settlement_as_close

0 implemented, 3 partial, 0 missing.

| Name | Kind | OpenTern status | Location | Notes |
|---|---|---|---|---|
| `settlement_as_close.inherit` | constant | partial | `crates/pine/src/compile.rs:1219 (prefix)` | Accepted; no settlement prices from the host. |
| `settlement_as_close.off` | constant | partial | `crates/pine/src/compile.rs:1219 (prefix)` | Accepted; no settlement prices from the host. |
| `settlement_as_close.on` | constant | partial | `crates/pine/src/compile.rs:1219 (prefix)` | Accepted; no settlement prices from the host. |

### dividends

0 implemented, 5 partial, 0 missing.

| Name | Kind | OpenTern status | Location | Notes |
|---|---|---|---|---|
| `dividends.future_amount` | variable | partial | `crates/pine/src/natives/mod.rs:949` | Stub: always `na`. Needs dividend calendar from the host. |
| `dividends.future_ex_date` | variable | partial | `crates/pine/src/natives/mod.rs:950` | Stub: always `na`. Needs dividend calendar from the host. |
| `dividends.future_pay_date` | variable | partial | `crates/pine/src/natives/mod.rs:951` | Stub: always `na`. Needs dividend calendar from the host. |
| `dividends.gross` | constant | partial | `crates/pine/src/compile.rs:1221 (prefix)` | Accepted; `request.dividends` is missing. |
| `dividends.net` | constant | partial | `crates/pine/src/compile.rs:1221 (prefix)` | Accepted; `request.dividends` is missing. |

### splits

0 implemented, 2 partial, 0 missing.

| Name | Kind | OpenTern status | Location | Notes |
|---|---|---|---|---|
| `splits.denominator` | constant | partial | `crates/pine/src/compile.rs:1223 (prefix)` | Accepted; `request.splits` is missing. |
| `splits.numerator` | constant | partial | `crates/pine/src/compile.rs:1223 (prefix)` | Accepted; `request.splits` is missing. |

### earnings

0 implemented, 7 partial, 0 missing.

| Name | Kind | OpenTern status | Location | Notes |
|---|---|---|---|---|
| `earnings.future_eps` | variable | partial | `crates/pine/src/natives/mod.rs:952` | Stub: always `na`. Needs earnings calendar from the host. |
| `earnings.future_period_end_time` | variable | partial | `crates/pine/src/natives/mod.rs:953` | Stub: always `na`. Needs earnings calendar from the host. |
| `earnings.future_revenue` | variable | partial | `crates/pine/src/natives/mod.rs:954` | Stub: always `na`. Needs earnings calendar from the host. |
| `earnings.future_time` | variable | partial | `crates/pine/src/natives/mod.rs:955` | Stub: always `na`. Needs earnings calendar from the host. |
| `earnings.actual` | constant | partial | `crates/pine/src/compile.rs:1222 (prefix)` | Accepted; `request.earnings` is missing. |
| `earnings.estimate` | constant | partial | `crates/pine/src/compile.rs:1222 (prefix)` | Accepted; `request.earnings` is missing. |
| `earnings.standardized` | constant | partial | `crates/pine/src/compile.rs:1222 (prefix)` | Accepted; `request.earnings` is missing. |

### barmerge

4 implemented, 0 partial, 0 missing.

| Name | Kind | OpenTern status | Location | Notes |
|---|---|---|---|---|
| `barmerge.gaps_off` | constant | implemented | `crates/pine/src/compile.rs:1186` |  |
| `barmerge.gaps_on` | constant | implemented | `crates/pine/src/compile.rs:1185` |  |
| `barmerge.lookahead_off` | constant | implemented | `crates/pine/src/compile.rs:1186` |  |
| `barmerge.lookahead_on` | constant | implemented | `crates/pine/src/compile.rs:1185` |  |

### footprint / volume_row / aggressor

0 implemented, 0 partial, 20 missing.

| Name | Kind | OpenTern status | Location | Notes |
|---|---|---|---|---|
| `footprint.buy_volume` | function | missing | — | Footprint data (needs `request.footprint` and intrabar trades with aggressor side from the host). |
| `footprint.delta` | function | missing | — | Footprint data (needs `request.footprint` and intrabar trades with aggressor side from the host). |
| `footprint.get_row_by_price` | function | missing | — | Footprint data (needs `request.footprint` and intrabar trades with aggressor side from the host). |
| `footprint.poc` | function | missing | — | Footprint data (needs `request.footprint` and intrabar trades with aggressor side from the host). |
| `footprint.rows` | function | missing | — | Footprint data (needs `request.footprint` and intrabar trades with aggressor side from the host). |
| `footprint.sell_volume` | function | missing | — | Footprint data (needs `request.footprint` and intrabar trades with aggressor side from the host). |
| `footprint.total_volume` | function | missing | — | Footprint data (needs `request.footprint` and intrabar trades with aggressor side from the host). |
| `footprint.vah` | function | missing | — | Footprint data (needs `request.footprint` and intrabar trades with aggressor side from the host). |
| `footprint.val` | function | missing | — | Footprint data (needs `request.footprint` and intrabar trades with aggressor side from the host). |
| `volume_row.buy_volume` | function | missing | — | Footprint data (needs `request.footprint` and intrabar trades with aggressor side from the host). |
| `volume_row.delta` | function | missing | — | Footprint data (needs `request.footprint` and intrabar trades with aggressor side from the host). |
| `volume_row.down_price` | function | missing | — | Footprint data (needs `request.footprint` and intrabar trades with aggressor side from the host). |
| `volume_row.has_buy_imbalance` | function | missing | — | Footprint data (needs `request.footprint` and intrabar trades with aggressor side from the host). |
| `volume_row.has_sell_imbalance` | function | missing | — | Footprint data (needs `request.footprint` and intrabar trades with aggressor side from the host). |
| `volume_row.sell_volume` | function | missing | — | Footprint data (needs `request.footprint` and intrabar trades with aggressor side from the host). |
| `volume_row.total_volume` | function | missing | — | Footprint data (needs `request.footprint` and intrabar trades with aggressor side from the host). |
| `volume_row.up_price` | function | missing | — | Footprint data (needs `request.footprint` and intrabar trades with aggressor side from the host). |
| `aggressor_side` | variable | missing | — | Needs per-tick aggressor side (1T charts) from the host. |
| `aggressor.buy` | constant | missing | — | Not defined (needs tick aggressor data). |
| `aggressor.sell` | constant | missing | — | Not defined (needs tick aggressor data). |

### Boolean literals (true, false)

2 implemented, 0 partial, 0 missing.

| Name | Kind | OpenTern status | Location | Notes |
|---|---|---|---|---|
| `false` | constant | implemented | `crates/pine/src/parser.rs:928` |  |
| `true` | constant | implemented | `crates/pine/src/parser.rs:928` |  |

### Types

15 implemented, 3 partial, 2 missing.

| Name | Kind | OpenTern status | Location | Notes |
|---|---|---|---|---|
| `array` | type | implemented | `crates/pine/src/heap.rs:90` | Heap object (`Obj`), referenced by `V::Ref`. |
| `bool` | type | implemented | `crates/pine/src/value.rs:9` | Variant of the dynamic value `V`. |
| `box` | type | implemented | `crates/pine/src/heap.rs:110` | Heap object (`Obj`), referenced by `V::Ref`. |
| `chart.point` | type | implemented | `crates/pine/src/run.rs:13` | Fields index, time, price. |
| `color` | type | implemented | `crates/pine/src/value.rs:9` | Variant of the dynamic value `V`. |
| `const` | type | partial | `crates/pine/src/parser.rs:108` | Parsed as a qualifier but not type-checked: OpenTern is dynamically typed, so const/simple/series errors are not reported. |
| `float` | type | implemented | `crates/pine/src/value.rs:9` | Variant of the dynamic value `V`. |
| `footprint` | type | missing | — | Footprint types not implemented. |
| `int` | type | implemented | `crates/pine/src/value.rs:9` | Variant of the dynamic value `V`. |
| `label` | type | implemented | `crates/pine/src/heap.rs:108` | Heap object (`Obj`), referenced by `V::Ref`. |
| `line` | type | implemented | `crates/pine/src/heap.rs:109` | Heap object (`Obj`), referenced by `V::Ref`. |
| `linefill` | type | implemented | `crates/pine/src/heap.rs:112` | Heap object (`Obj`), referenced by `V::Ref`. |
| `map` | type | implemented | `crates/pine/src/heap.rs:97` | Heap object (`Obj`), referenced by `V::Ref`. |
| `matrix` | type | implemented | `crates/pine/src/heap.rs:98` | Heap object (`Obj`), referenced by `V::Ref`. |
| `polyline` | type | implemented | `crates/pine/src/heap.rs:117` | Heap object (`Obj`), referenced by `V::Ref`. |
| `series` | type | partial | `crates/pine/src/parser.rs:108` | Parsed as a qualifier but not type-checked: OpenTern is dynamically typed, so const/simple/series errors are not reported. |
| `simple` | type | partial | `crates/pine/src/parser.rs:108` | Parsed as a qualifier but not type-checked: OpenTern is dynamically typed, so const/simple/series errors are not reported. |
| `string` | type | implemented | `crates/pine/src/value.rs:9` | Variant of the dynamic value `V`. |
| `table` | type | implemented | `crates/pine/src/heap.rs:111` | Heap object (`Obj`), referenced by `V::Ref`. |
| `volume_row` | type | missing | — | Footprint types not implemented. |

## Language: keywords, operators, annotations

### Keywords

22 implemented, 0 partial, 1 missing.

| Name | Kind | OpenTern status | Location | Notes |
|---|---|---|---|---|
| `or` | keyword | implemented | `crates/pine/src/parser.rs:755` |  |
| `and` | keyword | implemented | `crates/pine/src/parser.rs:765` |  |
| `not` | keyword | implemented | `crates/pine/src/parser.rs:773` |  |
| `if` | keyword | implemented | `crates/pine/src/parser.rs:661` | Statement and expression forms. |
| `switch` | keyword | implemented | `crates/pine/src/parser.rs:667` | With and without a subject expression. |
| `for` | keyword | implemented | `crates/pine/src/parser.rs:574` |  |
| `for...in` | keyword | implemented | `crates/pine/src/parser.rs:581` | `for x in coll` and `for [i, x] in coll`. |
| `while` | keyword | implemented | `crates/pine/src/parser.rs:623` |  |
| `var` | keyword | implemented | `crates/pine/src/parser.rs:448` |  |
| `varip` | keyword | implemented | `crates/pine/src/parser.rs:446` | Also `varip` UDT fields. |
| `once` | keyword | missing | — | New `once [condition]` block (runs its body only the first time). Not in the parser. |
| `import` | keyword | implemented | `crates/pine/src/parser.rs:306` | `publisher/name/version as alias`; resolves to scripts-folder libraries by title or bundled TradingView/ta, RelativeValue. |
| `enum` | keyword | implemented | `crates/pine/src/parser.rs:356` |  |
| `export` | keyword | implemented | `crates/pine/src/parser.rs:305` |  |
| `type` | keyword | implemented | `crates/pine/src/parser.rs:325` |  |
| `method` | keyword | implemented | `crates/pine/src/parser.rs:394` |  |
| `else` | keyword | implemented | `crates/pine/src/parser.rs:712` |  |
| `to` | keyword | implemented | `crates/pine/src/parser.rs:608` |  |
| `by` | keyword | implemented | `crates/pine/src/parser.rs:612` |  |
| `break` | keyword | implemented | `crates/pine/src/parser.rs:431` |  |
| `continue` | keyword | implemented | `crates/pine/src/parser.rs:434` |  |
| `as` | keyword | implemented | `crates/pine/src/parser.rs:318` |  |
| `in` | keyword | implemented | `crates/pine/src/parser.rs:581` |  |

### Operators

23 implemented, 0 partial, 0 missing.

| Name | Kind | OpenTern status | Location | Notes |
|---|---|---|---|---|
| `?:` | operator | implemented | `crates/pine/src/parser.rs:741` |  |
| `+ (binary)` | operator | implemented | `crates/pine/src/parser.rs:807` |  |
| `+ (unary)` | operator | implemented | `crates/pine/src/parser.rs:833` |  |
| `- (binary)` | operator | implemented | `crates/pine/src/parser.rs:807` |  |
| `- (unary)` | operator | implemented | `crates/pine/src/parser.rs:833` |  |
| `[]` | operator | implemented | `crates/pine/src/parser.rs:848` | Negative offsets rejected. |
| `=` | operator | implemented | `crates/pine/src/parser.rs:443` |  |
| `:=` | operator | implemented | `crates/pine/src/parser.rs:525` |  |
| `==` | operator | implemented | `crates/pine/src/parser.rs:783` |  |
| `!=` | operator | implemented | `crates/pine/src/parser.rs:783` |  |
| `>` | operator | implemented | `crates/pine/src/parser.rs:795` |  |
| `<` | operator | implemented | `crates/pine/src/parser.rs:795` |  |
| `>=` | operator | implemented | `crates/pine/src/parser.rs:795` |  |
| `<=` | operator | implemented | `crates/pine/src/parser.rs:795` |  |
| `*` | operator | implemented | `crates/pine/src/parser.rs:819` |  |
| `/` | operator | implemented | `crates/pine/src/parser.rs:819` |  |
| `%` | operator | implemented | `crates/pine/src/parser.rs:819` |  |
| `+=` | operator | implemented | `crates/pine/src/parser.rs:118` |  |
| `-=` | operator | implemented | `crates/pine/src/parser.rs:118` |  |
| `*=` | operator | implemented | `crates/pine/src/parser.rs:118` |  |
| `/=` | operator | implemented | `crates/pine/src/parser.rs:118` |  |
| `%=` | operator | implemented | `crates/pine/src/parser.rs:118` |  |
| `=>` | operator | implemented | `crates/pine/src/parser.rs:641` |  |

### Annotations

1 implemented, 8 partial, 1 missing.

| Name | Kind | OpenTern status | Location | Notes |
|---|---|---|---|---|
| `@version=` | annotation | implemented | `crates/pine/src/lib.rs:418` | v5 assumed when missing; older versions accepted with renames. |
| `@description` | annotation | partial | — | Treated as a comment: no effect on compilation (correct), but no editor hover docs generated from it. |
| `@enum` | annotation | partial | — | Treated as a comment: no effect on compilation (correct), but no editor hover docs generated from it. |
| `@function` | annotation | partial | — | Treated as a comment: no effect on compilation (correct), but no editor hover docs generated from it. |
| `@param` | annotation | partial | — | Treated as a comment: no effect on compilation (correct), but no editor hover docs generated from it. |
| `@returns` | annotation | partial | — | Treated as a comment: no effect on compilation (correct), but no editor hover docs generated from it. |
| `@variable` | annotation | partial | — | Treated as a comment: no effect on compilation (correct), but no editor hover docs generated from it. |
| `@type` | annotation | partial | — | Treated as a comment: no effect on compilation (correct), but no editor hover docs generated from it. |
| `@field` | annotation | partial | — | Treated as a comment: no effect on compilation (correct), but no editor hover docs generated from it. |
| `@strategy_alert_message` | annotation | missing | — | Strategy order-fill alerts are not implemented. |

## Methods

The reference lists 213 built-in methods (`id.method(...)` forms). OpenTern resolves a method on a built-in receiver through `NativeMethods` (natives/mod.rs:198) over the families array, map, matrix, str, color, math and the drawing types, calling the same native as the function. Status follows the function unless noted.

181 implemented, 15 partial, 17 missing.

| Method | OpenTern status | Location | Notes |
|---|---|---|---|
| `box.copy` | implemented | crates/pine/src/natives/draw.rs:642 | Same as the function. |
| `box.delete` | implemented | crates/pine/src/natives/draw.rs:641 | Same as the function. |
| `box.get_left` | implemented | crates/pine/src/natives/draw.rs:635 | Same as the function. |
| `box.get_right` | implemented | crates/pine/src/natives/draw.rs:636 | Same as the function. |
| `box.get_top` | implemented | crates/pine/src/natives/draw.rs:637 | Same as the function. |
| `box.get_bottom` | implemented | crates/pine/src/natives/draw.rs:638 | Same as the function. |
| `box.set_left` | implemented | crates/pine/src/natives/draw.rs:564 | Same as the function. |
| `box.set_lefttop` | implemented | crates/pine/src/natives/draw.rs:576 | Same as the function. |
| `box.set_right` | implemented | crates/pine/src/natives/draw.rs:567 | Same as the function. |
| `box.set_rightbottom` | implemented | crates/pine/src/natives/draw.rs:580 | Same as the function. |
| `box.set_top` | implemented | crates/pine/src/natives/draw.rs:570 | Same as the function. |
| `box.set_bottom` | implemented | crates/pine/src/natives/draw.rs:573 | Same as the function. |
| `box.set_border_color` | implemented | crates/pine/src/natives/draw.rs:584 | Same as the function. |
| `box.set_bgcolor` | implemented | crates/pine/src/natives/draw.rs:587 | Same as the function. |
| `box.set_border_width` | implemented | crates/pine/src/natives/draw.rs:590 | Same as the function. |
| `box.set_border_style` | implemented | crates/pine/src/natives/draw.rs:593 | Same as the function. |
| `box.set_extend` | implemented | crates/pine/src/natives/draw.rs:596 | Same as the function. |
| `box.set_xloc` | implemented | crates/pine/src/natives/draw.rs:614 | Same as the function. |
| `box.set_text_font_family` | partial | crates/pine/src/natives/draw.rs:843 | No-op: fonts, bold/italic and wrapping are not drawn. |
| `box.set_text_halign` | implemented | crates/pine/src/natives/draw.rs:608 | Same as the function. |
| `box.set_text_valign` | implemented | crates/pine/src/natives/draw.rs:611 | Same as the function. |
| `box.set_text_size` | implemented | crates/pine/src/natives/draw.rs:605 | Same as the function. |
| `box.set_text` | implemented | crates/pine/src/natives/draw.rs:599 | Same as the function. |
| `box.set_text_formatting` | partial | crates/pine/src/natives/draw.rs:846 | No-op: fonts, bold/italic and wrapping are not drawn. |
| `box.set_text_color` | implemented | crates/pine/src/natives/draw.rs:602 | Same as the function. |
| `line.copy` | implemented | crates/pine/src/natives/draw.rs:540 | Same as the function. |
| `box.set_text_wrap` | partial | crates/pine/src/natives/draw.rs:849 | No-op: fonts, bold/italic and wrapping are not drawn. |
| `line.set_x1` | implemented | crates/pine/src/natives/draw.rs:470 | Same as the function. |
| `line.set_y1` | implemented | crates/pine/src/natives/draw.rs:476 | Same as the function. |
| `line.set_xy1` | implemented | crates/pine/src/natives/draw.rs:482 | Same as the function. |
| `line.set_x2` | implemented | crates/pine/src/natives/draw.rs:473 | Same as the function. |
| `line.set_y2` | implemented | crates/pine/src/natives/draw.rs:479 | Same as the function. |
| `line.set_xy2` | implemented | crates/pine/src/natives/draw.rs:486 | Same as the function. |
| `line.set_xloc` | implemented | crates/pine/src/natives/draw.rs:490 | Same as the function. |
| `line.set_extend` | implemented | crates/pine/src/natives/draw.rs:495 | Same as the function. |
| `line.set_color` | implemented | crates/pine/src/natives/draw.rs:498 | Same as the function. |
| `line.set_style` | implemented | crates/pine/src/natives/draw.rs:501 | Same as the function. |
| `line.set_width` | implemented | crates/pine/src/natives/draw.rs:504 | Same as the function. |
| `line.delete` | implemented | crates/pine/src/natives/draw.rs:539 | Same as the function. |
| `line.get_x1` | implemented | crates/pine/src/natives/draw.rs:523 | Same as the function. |
| `line.get_y1` | implemented | crates/pine/src/natives/draw.rs:525 | Same as the function. |
| `line.get_x2` | implemented | crates/pine/src/natives/draw.rs:524 | Same as the function. |
| `line.get_y2` | implemented | crates/pine/src/natives/draw.rs:526 | Same as the function. |
| `line.get_price` | implemented | crates/pine/src/natives/draw.rs:527 | Same as the function. |
| `label.copy` | implemented | crates/pine/src/natives/draw.rs:452 | Same as the function. |
| `linefill.delete` | implemented | crates/pine/src/natives/draw.rs:895 | Same as the function. |
| `linefill.set_color` | implemented | crates/pine/src/natives/draw.rs:869 | Same as the function. |
| `linefill.get_line1` | implemented | crates/pine/src/natives/draw.rs:877 | Same as the function. |
| `linefill.get_line2` | implemented | crates/pine/src/natives/draw.rs:886 | Same as the function. |
| `label.set_x` | implemented | crates/pine/src/natives/draw.rs:384 | Same as the function. |
| `label.set_y` | implemented | crates/pine/src/natives/draw.rs:387 | Same as the function. |
| `label.set_xy` | implemented | crates/pine/src/natives/draw.rs:390 | Same as the function. |
| `label.set_xloc` | implemented | crates/pine/src/natives/draw.rs:394 | Same as the function. |
| `label.set_yloc` | implemented | crates/pine/src/natives/draw.rs:398 | Same as the function. |
| `label.set_text` | implemented | crates/pine/src/natives/draw.rs:401 | Same as the function. |
| `label.set_text_formatting` | partial | crates/pine/src/natives/draw.rs:840 | No-op: fonts, bold/italic and wrapping are not drawn. |
| `label.set_text_font_family` | partial | crates/pine/src/natives/draw.rs:837 | No-op: fonts, bold/italic and wrapping are not drawn. |
| `label.set_color` | implemented | crates/pine/src/natives/draw.rs:404 | Same as the function. |
| `label.set_style` | implemented | crates/pine/src/natives/draw.rs:410 | Same as the function. |
| `label.set_textcolor` | implemented | crates/pine/src/natives/draw.rs:407 | Same as the function. |
| `label.set_size` | implemented | crates/pine/src/natives/draw.rs:413 | Same as the function. |
| `label.set_textalign` | implemented | crates/pine/src/natives/draw.rs:416 | Same as the function. |
| `label.set_tooltip` | implemented | crates/pine/src/natives/draw.rs:419 | Same as the function. |
| `label.delete` | implemented | crates/pine/src/natives/draw.rs:451 | Same as the function. |
| `label.get_x` | implemented | crates/pine/src/natives/draw.rs:430 | Same as the function. |
| `label.get_y` | implemented | crates/pine/src/natives/draw.rs:437 | Same as the function. |
| `label.get_text` | implemented | crates/pine/src/natives/draw.rs:444 | Same as the function. |
| `array.copy` | implemented | crates/pine/src/natives/collections.rs:259 | Same as the function. |
| `array.slice` | implemented | crates/pine/src/natives/collections.rs:263 | Same as the function. |
| `array.size` | implemented | crates/pine/src/natives/collections.rs:180 | Same as the function. |
| `array.first` | implemented | crates/pine/src/natives/collections.rs:193 | Same as the function. |
| `array.last` | implemented | crates/pine/src/natives/collections.rs:199 | Same as the function. |
| `array.every` | implemented | crates/pine/src/natives/collections.rs:447 | Same as the function. |
| `array.some` | implemented | crates/pine/src/natives/collections.rs:450 | Same as the function. |
| `array.get` | implemented | crates/pine/src/natives/collections.rs:183 | Same as the function. |
| `array.min` | implemented | crates/pine/src/natives/collections.rs:315 | Same as the function. |
| `array.max` | implemented | crates/pine/src/natives/collections.rs:322 | Same as the function. |
| `array.range` | implemented | crates/pine/src/natives/collections.rs:329 | Same as the function. |
| `array.sum` | implemented | crates/pine/src/natives/collections.rs:303 | Same as the function. |
| `array.set` | implemented | crates/pine/src/natives/collections.rs:187 | Same as the function. |
| `array.fill` | implemented | crates/pine/src/natives/collections.rs:427 | Same as the function. |
| `array.insert` | implemented | crates/pine/src/natives/collections.rs:231 | Same as the function. |
| `array.join` | implemented | crates/pine/src/natives/collections.rs:438 | Same as the function. |
| `array.push` | implemented | crates/pine/src/natives/collections.rs:205 | Same as the function. |
| `array.remove` | implemented | crates/pine/src/natives/collections.rs:243 | Same as the function. |
| `array.pop` | implemented | crates/pine/src/natives/collections.rs:219 | Same as the function. |
| `array.clear` | implemented | crates/pine/src/natives/collections.rs:248 | Same as the function. |
| `array.sort` | partial | crates/pine/src/natives/collections.rs:409 | `sort_field` parameter missing (sorting arrays of UDT objects by a field); named use is a compile error. |
| `array.sort_indices` | partial | crates/pine/src/natives/collections.rs:415 | `sort_field` parameter missing (sorting arrays of UDT objects by a field); named use is a compile error. |
| `array.percentrank` | implemented | crates/pine/src/natives/collections.rs:379 | Same as the function. |
| `array.percentile_nearest_rank` | implemented | crates/pine/src/natives/collections.rs:373 | Same as the function. |
| `array.percentile_linear_interpolation` | implemented | crates/pine/src/natives/collections.rs:364 | Same as the function. |
| `array.abs` | implemented | crates/pine/src/natives/collections.rs:398 | Same as the function. |
| `array.binary_search` | partial | crates/pine/src/natives/collections.rs:453 | `sort_field` parameter missing (sorting arrays of UDT objects by a field); named use is a compile error. |
| `array.binary_search_leftmost` | partial | crates/pine/src/natives/collections.rs:461 | `sort_field` parameter missing (sorting arrays of UDT objects by a field); named use is a compile error. |
| `array.binary_search_rightmost` | partial | crates/pine/src/natives/collections.rs:473 | `sort_field` parameter missing (sorting arrays of UDT objects by a field); named use is a compile error. |
| `array.concat` | implemented | crates/pine/src/natives/collections.rs:252 | Same as the function. |
| `array.avg` | implemented | crates/pine/src/natives/collections.rs:307 | Same as the function. |
| `array.stdev` | implemented | crates/pine/src/natives/collections.rs:344 | Same as the function. |
| `array.variance` | implemented | crates/pine/src/natives/collections.rs:348 | Same as the function. |
| `array.covariance` | implemented | crates/pine/src/natives/collections.rs:352 | Same as the function. |
| `array.mode` | implemented | crates/pine/src/natives/collections.rs:341 | Same as the function. |
| `array.median` | implemented | crates/pine/src/natives/collections.rs:337 | Same as the function. |
| `array.standardize` | implemented | crates/pine/src/natives/collections.rs:390 | Same as the function. |
| `array.indexof` | implemented | crates/pine/src/natives/collections.rs:285 | Same as the function. |
| `array.lastindexof` | implemented | crates/pine/src/natives/collections.rs:294 | Same as the function. |
| `array.includes` | implemented | crates/pine/src/natives/collections.rs:282 | Same as the function. |
| `array.shift` | implemented | crates/pine/src/natives/collections.rs:224 | Same as the function. |
| `array.unshift` | implemented | crates/pine/src/natives/collections.rs:213 | Same as the function. |
| `array.reverse` | implemented | crates/pine/src/natives/collections.rs:423 | Same as the function. |
| `table.delete` | implemented | crates/pine/src/natives/draw.rs:850 | Same as the function. |
| `table.set_position` | implemented | crates/pine/src/natives/draw.rs:808 | Same as the function. |
| `table.set_bgcolor` | implemented | crates/pine/src/natives/draw.rs:790 | Same as the function. |
| `table.set_frame_color` | implemented | crates/pine/src/natives/draw.rs:796 | Same as the function. |
| `table.set_border_color` | implemented | crates/pine/src/natives/draw.rs:802 | Same as the function. |
| `table.set_frame_width` | implemented | crates/pine/src/natives/draw.rs:814 | Same as the function. |
| `table.set_border_width` | implemented | crates/pine/src/natives/draw.rs:820 | Same as the function. |
| `table.cell` | partial | crates/pine/src/natives/draw.rs:679 | `text_font_family`, `text_formatting` ignored. |
| `table.cell_set_text` | implemented | crates/pine/src/natives/draw.rs:716 | Same as the function. |
| `table.cell_set_text_formatting` | partial | crates/pine/src/natives/draw.rs:833 | No-op: fonts, bold/italic and wrapping are not drawn. |
| `table.cell_set_text_font_family` | partial | crates/pine/src/natives/draw.rs:828 | No-op: fonts, bold/italic and wrapping are not drawn. |
| `table.cell_set_tooltip` | implemented | crates/pine/src/natives/draw.rs:756 | Same as the function. |
| `table.cell_set_width` | implemented | crates/pine/src/natives/draw.rs:746 | Same as the function. |
| `table.cell_set_height` | implemented | crates/pine/src/natives/draw.rs:751 | Same as the function. |
| `table.cell_set_text_color` | implemented | crates/pine/src/natives/draw.rs:721 | Same as the function. |
| `table.cell_set_text_halign` | implemented | crates/pine/src/natives/draw.rs:736 | Same as the function. |
| `table.cell_set_text_valign` | implemented | crates/pine/src/natives/draw.rs:741 | Same as the function. |
| `table.cell_set_text_size` | implemented | crates/pine/src/natives/draw.rs:731 | Same as the function. |
| `table.cell_set_bgcolor` | implemented | crates/pine/src/natives/draw.rs:726 | Same as the function. |
| `table.clear` | implemented | crates/pine/src/natives/draw.rs:761 | Same as the function. |
| `matrix.row` | implemented | crates/pine/src/natives/collections.rs:570 | Same as the function. |
| `matrix.col` | implemented | crates/pine/src/natives/collections.rs:576 | Same as the function. |
| `matrix.reshape` | implemented | crates/pine/src/natives/collections.rs:737 | Same as the function. |
| `matrix.get` | implemented | crates/pine/src/natives/collections.rs:551 | Same as the function. |
| `matrix.set` | implemented | crates/pine/src/natives/collections.rs:556 | Same as the function. |
| `matrix.add_row` | implemented | crates/pine/src/natives/collections.rs:582 | Same as the function. |
| `matrix.add_col` | implemented | crates/pine/src/natives/collections.rs:615 | Same as the function. |
| `matrix.remove_row` | implemented | crates/pine/src/natives/collections.rs:652 | Same as the function. |
| `matrix.remove_col` | implemented | crates/pine/src/natives/collections.rs:670 | Same as the function. |
| `matrix.fill` | implemented | crates/pine/src/natives/collections.rs:701 | Same as the function. |
| `matrix.submatrix` | implemented | crates/pine/src/natives/collections.rs:870 | Same as the function. |
| `matrix.copy` | implemented | crates/pine/src/natives/collections.rs:722 | Same as the function. |
| `matrix.columns` | implemented | crates/pine/src/natives/collections.rs:544 | Same as the function. |
| `matrix.rows` | implemented | crates/pine/src/natives/collections.rs:541 | Same as the function. |
| `matrix.elements_count` | implemented | crates/pine/src/natives/collections.rs:547 | Same as the function. |
| `matrix.concat` | implemented | crates/pine/src/natives/collections.rs:1084 | Same as the function. |
| `matrix.swap_rows` | implemented | crates/pine/src/natives/collections.rs:843 | Same as the function. |
| `matrix.swap_columns` | implemented | crates/pine/src/natives/collections.rs:856 | Same as the function. |
| `matrix.reverse` | implemented | crates/pine/src/natives/collections.rs:1105 | Same as the function. |
| `matrix.sort` | partial | crates/pine/src/natives/collections.rs:1113 | `sort_field` parameter missing (sorting arrays of UDT objects by a field); named use is a compile error. |
| `matrix.det` | implemented | crates/pine/src/natives/collections.rs:820 | Same as the function. |
| `matrix.min` | implemented | crates/pine/src/natives/collections.rs:802 | Same as the function. |
| `matrix.max` | implemented | crates/pine/src/natives/collections.rs:807 | Same as the function. |
| `matrix.avg` | implemented | crates/pine/src/natives/collections.rs:794 | Same as the function. |
| `matrix.median` | implemented | crates/pine/src/natives/collections.rs:812 | Same as the function. |
| `matrix.mode` | implemented | crates/pine/src/natives/collections.rs:1102 | Same as the function. |
| `matrix.transpose` | implemented | crates/pine/src/natives/collections.rs:727 | Same as the function. |
| `matrix.sum` | implemented | crates/pine/src/natives/collections.rs:752 | Same as the function. |
| `matrix.diff` | implemented | crates/pine/src/natives/collections.rs:755 | Same as the function. |
| `matrix.mult` | implemented | crates/pine/src/natives/collections.rs:758 | Same as the function. |
| `matrix.pinv` | implemented | crates/pine/src/natives/collections.rs:1169 | Same as the function. |
| `matrix.inv` | implemented | crates/pine/src/natives/collections.rs:828 | Same as the function. |
| `matrix.rank` | implemented | crates/pine/src/natives/collections.rs:1165 | Same as the function. |
| `matrix.trace` | implemented | crates/pine/src/natives/collections.rs:816 | Same as the function. |
| `matrix.eigenvalues` | implemented | crates/pine/src/natives/collections.rs:1184 | Same as the function. |
| `matrix.eigenvectors` | implemented | crates/pine/src/natives/collections.rs:1189 | Same as the function. |
| `matrix.kron` | implemented | crates/pine/src/natives/collections.rs:1150 | Same as the function. |
| `matrix.pow` | implemented | crates/pine/src/natives/collections.rs:1132 | Same as the function. |
| `matrix.is_zero` | implemented | crates/pine/src/natives/collections.rs:1194 | Same as the function. |
| `matrix.is_identity` | implemented | crates/pine/src/natives/collections.rs:1200 | Same as the function. |
| `matrix.is_binary` | implemented | crates/pine/src/natives/collections.rs:1197 | Same as the function. |
| `matrix.is_symmetric` | implemented | crates/pine/src/natives/collections.rs:1212 | Same as the function. |
| `matrix.is_antisymmetric` | implemented | crates/pine/src/natives/collections.rs:1216 | Same as the function. |
| `matrix.is_diagonal` | implemented | crates/pine/src/natives/collections.rs:1204 | Same as the function. |
| `matrix.is_antidiagonal` | implemented | crates/pine/src/natives/collections.rs:1208 | Same as the function. |
| `matrix.is_triangular` | implemented | crates/pine/src/natives/collections.rs:1220 | Same as the function. |
| `matrix.is_stochastic` | implemented | crates/pine/src/natives/collections.rs:1226 | Same as the function. |
| `matrix.is_square` | implemented | crates/pine/src/natives/collections.rs:839 | Same as the function. |
| `table.merge_cells` | implemented | crates/pine/src/natives/draw.rs:779 | Same as the function. |
| `chart.point.copy` | partial | crates/pine/src/natives/draw.rs:358 | Unverified: `chart.point` is not a native method family; the function form works. |
| `line.set_first_point` | implemented | crates/pine/src/natives/draw.rs:507 | Same as the function. |
| `line.set_second_point` | implemented | crates/pine/src/natives/draw.rs:515 | Same as the function. |
| `label.set_point` | implemented | crates/pine/src/natives/draw.rs:422 | Same as the function. |
| `box.set_top_left_point` | implemented | crates/pine/src/natives/draw.rs:619 | Same as the function. |
| `box.set_bottom_right_point` | implemented | crates/pine/src/natives/draw.rs:627 | Same as the function. |
| `map.copy` | implemented | crates/pine/src/natives/collections.rs:518 | Same as the function. |
| `map.size` | implemented | crates/pine/src/natives/collections.rs:503 | Same as the function. |
| `map.get` | implemented | crates/pine/src/natives/collections.rs:494 | Same as the function. |
| `map.contains` | implemented | crates/pine/src/natives/collections.rs:497 | Same as the function. |
| `map.keys` | implemented | crates/pine/src/natives/collections.rs:510 | Same as the function. |
| `map.values` | implemented | crates/pine/src/natives/collections.rs:514 | Same as the function. |
| `map.put` | implemented | crates/pine/src/natives/collections.rs:486 | Same as the function. |
| `map.put_all` | implemented | crates/pine/src/natives/collections.rs:522 | Same as the function. |
| `map.remove` | implemented | crates/pine/src/natives/collections.rs:500 | Same as the function. |
| `map.clear` | implemented | crates/pine/src/natives/collections.rs:506 | Same as the function. |
| `polyline.delete` | implemented | crates/pine/src/natives/draw.rs:942 | Same as the function. |
| `footprint.total_volume` | missing | — | Footprint data (needs `request.footprint` and intrabar trades with aggressor side from the host). |
| `footprint.buy_volume` | missing | — | Footprint data (needs `request.footprint` and intrabar trades with aggressor side from the host). |
| `footprint.sell_volume` | missing | — | Footprint data (needs `request.footprint` and intrabar trades with aggressor side from the host). |
| `footprint.delta` | missing | — | Footprint data (needs `request.footprint` and intrabar trades with aggressor side from the host). |
| `footprint.poc` | missing | — | Footprint data (needs `request.footprint` and intrabar trades with aggressor side from the host). |
| `footprint.vah` | missing | — | Footprint data (needs `request.footprint` and intrabar trades with aggressor side from the host). |
| `footprint.val` | missing | — | Footprint data (needs `request.footprint` and intrabar trades with aggressor side from the host). |
| `footprint.rows` | missing | — | Footprint data (needs `request.footprint` and intrabar trades with aggressor side from the host). |
| `footprint.get_row_by_price` | missing | — | Footprint data (needs `request.footprint` and intrabar trades with aggressor side from the host). |
| `volume_row.up_price` | missing | — | Footprint data (needs `request.footprint` and intrabar trades with aggressor side from the host). |
| `volume_row.down_price` | missing | — | Footprint data (needs `request.footprint` and intrabar trades with aggressor side from the host). |
| `volume_row.total_volume` | missing | — | Footprint data (needs `request.footprint` and intrabar trades with aggressor side from the host). |
| `volume_row.buy_volume` | missing | — | Footprint data (needs `request.footprint` and intrabar trades with aggressor side from the host). |
| `volume_row.sell_volume` | missing | — | Footprint data (needs `request.footprint` and intrabar trades with aggressor side from the host). |
| `volume_row.delta` | missing | — | Footprint data (needs `request.footprint` and intrabar trades with aggressor side from the host). |
| `volume_row.has_buy_imbalance` | missing | — | Footprint data (needs `request.footprint` and intrabar trades with aggressor side from the host). |
| `volume_row.has_sell_imbalance` | missing | — | Footprint data (needs `request.footprint` and intrabar trades with aggressor side from the host). |

## Not in the reference but accepted by OpenTern

- v4/v5 compatibility: `study()` (rejected in v6, compile.rs:4118), `security()`, `iff()` (compile.rs:2982), bare v4 names renamed to `ta.*`/`math.*`/`str.*` (`renamed`, compile.rs:1252), bare colour and style constants (`bare_constant`, compile.rs:1274), the `transp` argument of plots, the `when` argument of strategy orders, `input(type=…)`, `resolution`/`resolution_gaps` in `indicator()`.
- `matrix.new_float` (natives/collections.rs), not in the v6 reference.
- Limits: arrays and matrices up to 100,000 items, maps up to 50,000 keys, `str.repeat` up to 1,000,000 characters, polylines up to 10,000 points, tables up to 100×100, at most 4 nested `request.security` calls.
