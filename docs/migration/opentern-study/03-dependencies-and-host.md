# 03 — OpenTern Pine: dependencies, host integration and outputs model

Source studied: `ahaan-shah/opentern` at `3b1e4d7c026f587837fbf769f6d52d188d778bd6`,
cloned to `the OpenTern checkout`. The code was only read; nothing was built or run.
Paths below are relative to `crates/` in that clone unless they say otherwise. Joseph paths
start with `joseph:`.

Scope: what `crates/pine` needs from `opentern-core`, `opentern-series` and
`opentern-engine`; how the desktop app (`crates/app`) hosts each Pine use case; and the
full set of chart outputs a script produces. The Pine language core and the built-in
function inventory are covered by the companion studies.

---

## 1. Dependencies of the Pine crate

### 1.1 Crate graph

```
opentern-pine ──┬─> opentern-series ──> opentern-core
                ├─> opentern-engine ──> opentern-core
                └─> opentern-core
external: jiff 0.2, regex 1.12, serde_json 1, smallvec 1.15   (pine/Cargo.toml)
          serde (series); rayon, serde, serde_json (engine)
```

`opentern-core` brings heavy dependencies with it: rusqlite, keyring, ureq, snow, spake2,
zip and others (`core/Cargo.toml`). Pine, series and engine use none of them. They only
need the pure model, bartime and calendar modules.

Size of the Pine crate itself: **16,916 lines** of non-test Rust in `pine/src`, not
counting `tests.rs` and `hunt.rs`. On top of that there are 87 corpus scripts and their
oracles in `pine/tests/`.

### 1.2 What `crates/pine` uses (every import site)

| From | Item | Used at | What for |
|---|---|---|---|
| core | `Bar` | run.rs:21, natives/ta.rs:30,859, security.rs:23, lib.rs:246 | OHLCV + `time` (ms, bar open) |
| core | `Timeframe`, `Unit` | run.rs:21, natives/mod.rs:19, security.rs:23, lib.rs:249-261 | intervals, `timeframe.*`, `request.*` |
| core | `bartime::{DAY, date_of, days_to, midnight, session_on, local_day_in, close_in, day_of, local_day, market_of, open_in}` | run.rs:17-19 | `time_close`, daily-bar stamping, sessions, HTF bucket edges |
| core | `calendar::Market` | run.rs:20, security.rs:22 | the chart symbol's market, for session closes |
| core | `calendar::{Extended, us_extended, closes_at}` | natives/mod.rs:730-986 | `session.ispremarket/ispostmarket`, `barstate.isconfirmed` for daily bars |
| series | `study::{Study, Ctx, Out, Inputs, Output, Links, sessions, link_key/parse_link}` | run.rs:23,35,310,1516,1630-1640 | the bar-step contract (see §1.3) |
| series | `study::{Meta, Factory, Inputs, NullStudy, Display, Format, LineStyle, PlotStyle, InputKind, InputSpec, PlotSpec, PlotOptions, HLineSpec, FillSpec, FillBetween, FillVisibility, InputCondition, ArrowSize, Category, Offset, ShapeKind, Location, …}` | compile.rs:12-16,940, lib.rs:28, value.rs:17 | the declaration the compiler emits |
| series | `color::{Rgba, tv::BLUE}` | compile.rs:12,4387,4543,4781 | default plot colour |
| series | `drawings::{Drawings, Label, Line, Linefill, PineBox, Polyline, Table, TableCell, XLoc, NO_X}` | heap.rs:9,86, natives/draw.rs:11, lib.rs:32 (re-exported) | drawing objects handed to the chart |
| series | `ta::*` (see §1.4) | natives/ta.rs:9 | every `ta.*` call |
| engine | `Broker, Props, Order, OrderKind, OcaType, Trade, Lot, QtyType` | run.rs:22, natives/strategy.rs:7,94 | `strategy.*` |
| engine | `min_qty_for` | lib.rs:293 | `syminfo.mincontract` default |

Pine uses nothing from `series::builtins` or `series::profile`, and nothing from
`engine::{report, quant, alerts, paper}`. Those are used only by the host.

### 1.3 `opentern-series` — the study and output model

| File | Lines (non-test / total) | Needed by Pine? | Internal needs |
|---|---|---|---|
| `study.rs` | 1,432 / 1,432 | **yes, all of it** | `color::Rgba`, `drawings::Drawings`, core `Bar`, `Timeframe`, jiff |
| `ta.rs` | 1,004 / 1,311 | **yes, nearly all of it** | none (pure f64) |
| `drawings.rs` | 197 / 197 | **yes** | none |
| `color.rs` | 61 / 74 | **yes** (`Rgba`, `tv` palette) | none |
| `lib.rs` | 13 | re-exports | — |
| `profile.rs` | 238 / 332 | no (used by the app's volume profile and seasonality) | core `Bar` |
| `builtins/*` | 5,360 / 5,677 (9 files) | no (the Rust built-ins; Joseph already ported these) | ta, study |

**Minimal series subset: about 2,700 lines** (`study`, `ta`, `drawings`, `color`).

Key contracts in `study.rs`:

- **`trait Study: StudyClone + Send`** (study.rs:871-900):
  - `step(&Ctx, &mut Out)`
  - `as_any()`: the host downcasts it to `PineStudy` to read the broker, logs and alerts
  - `drawings()`
  - `carry`/`carry_bar`: `varip`, carried across ticks of the forming bar
  - `levels()`: hline prices driven by inputs
- **`Ctx`** (study.rs:778-795): `bar`, `index`, `new_session`, `tf`, `forming`, `count`
  (for `last_bar_index`), `last_time`, `loaded` (the bar from which realtime starts), and
  `links` (other studies' plots).
- **`Out`**, one bar (study.rs:825-841):
  - `values[plot]`
  - `colors[plot]`: palette index
  - `raw[plot]`: script colour 0xRRGGBBAA, where 0 means use the palette
  - `auxiliary[plot]`: `[text or wick, border]`
  - `fills[fill]` and `fill_raw[fill]`
  - `bg` and `bar`
  - `past`: colours written back onto earlier bars
- **`Output`**, whole series (study.rs:913-1013): column-major vectors of the same fields.
  Infinities are written as NaN (study.rs:988-991).
- **`Instance`** (study.rs:1029-1414) is the runtime the host drives. It holds:
  - `committed`: closed bars, each stepped once
  - `forming`: a throwaway clone for the last bar
  - `last_closed`: a confirmed last bar whose data may still be revised
  - `meanwhile`: the old state, shown while a re-run is in flight

  Its API:
  - `recompute*`: the whole history, cancellable through an `AtomicBool` checked every 64
    bars (study.rs:1251-1288, 1321)
  - `update_with_last`: new bars plus re-stepping the forming one (study.rs:1298-1385)
  - `realign`: shifts outputs and drawings when older bars are prepended (study.rs:1397-1413)
  - `show_meanwhile` (study.rs:1174-1188)
  - `set_links`, `linked_inputs`: an indicator reading another indicator, `study:<uid>:<plot>`
    (study.rs:71-83, 1130-1145)
- **`Meta`** (study.rs:615-627): `id`, `name`, `short`, `category`, `placement`
  (Overlay/Pane/Bottom), `format`, `inputs`, `plots`, `hlines`, `fills`, `build`. A compiled
  script is leaked as `&'static Meta` (pine_host.rs:374 does the same for placeholders),
  so recompiling leaks memory.
- **`Inputs`** (study.rs:654-770): `BTreeMap<String, Value{Int, Float, Bool, Text}>`,
  serde-serialisable. `normalized()` clamps and coerces values against `InputKind`.
  `InputKind` (study.rs:93-135) has Int, Float, Bool, Source, Choice, NumericChoice, Text,
  TextArea, Timeframe, Session, Time (ms as text), Price, Color ("#RRGGBBAA"), Symbol.
- **`sessions(bars, tf, tz)`** (study.rs:1418-1432) marks the first bar of each exchange-local
  day.

### 1.4 `ta.rs` primitives Pine uses, and Joseph equivalents

Every `ta.*` native wraps one of these, with per-call-site state (natives/ta.rs:1-40).
Joseph's `crates/indicators` (`joseph-indicators`) already ports OpenTern v0.3.15's 102
built-ins. It has a **smaller public `ta` module**; many primitives live privately inside
`families/`.

| OpenTern `series::ta` | Pine uses it for | Joseph equivalent | Status |
|---|---|---|---|
| `NA`, `na`, `nz`, `max`, `min`, `div` (NaN on /0) | everywhere | `ta::NA`, `ta::nz`, `ta::safe_div` (joseph: crates/indicators/src/ta.rs:13-21) | public; `na`/`max`/`min` are trivial |
| `Hist` (ring, newest at 0; `window`, `seen`) | windowed calls, `Win`/`Win2` state | `ta::Window` (`get`, `complete`, `is_full`) | public, renamed |
| `Prev`, `Sum`, `Sma`, `Change` | `ta.sma`, `ta.change`, `math.sum` | `ta::Prev`, `Sum`, `Sma`, `Change` | public |
| `Smooth`, `ema()`, `rma()` | `ta.ema`, `ta.rma` | `ta::Smooth::ema/rma/with_alpha` | public |
| `Wma` | `ta.wma` | `ta::Wma` | public |
| `Vwma` | `ta.vwma` | `families/ma.rs:35 Vwma` (also osc.rs:176, wave2/averages.rs:21) | **private, duplicated** |
| `Hma` | `ta.hma` | `families/ma.rs:63 Hull` | private (`pub(super)`) |
| `Alma` | `ta.alma` | `families/ma.rs:95 Alma` | private |
| `Linreg` | `ta.linreg` | `ta::Linreg` | public |
| `Stdev` (`new`, `with(biased)`, `variance`) | `ta.stdev`, `ta.variance` | `ta::Stdev` (`with_bias`, `variance`) | public |
| `Dev` | `ta.dev` | `ta::MeanDeviation` | public, renamed |
| `Extreme` (`highest`/`lowest`, `update_with_offset`) | `ta.highest/lowest/highestbars/lowestbars` | `ta::Extreme` | public |
| `Roc` | `ta.roc` | `families/osc.rs:158 Roc` | private |
| `Rsi` | `ta.rsi` | `ta::Rsi` | public |
| `Tr::new(handle_na)` | `ta.tr(handle_na)` | `ta::TrueRange` (**no `handle_na` flag**) | public, needs the flag |
| `Atr` | `ta.atr` | `ta::Atr` | public |
| `Stoch` | `ta.stoch` | `ta::Stoch` | public |
| `Cci` | `ta.cci` | `families/osc.rs:383` and `wave2/oscillators.rs:403` | private, duplicated |
| `Cum` | `ta.cum` | `families/volume.rs:65 Cumulative` | private |
| `FixNan` | `fixnan` | `families/trend.rs:129 FixNan` | private |
| `Mfi` | `ta.mfi` | `families/volume.rs:174 MoneyFlowIndex` | private |
| `Dmi` | `ta.dmi` | `families/trend.rs:183 Directional` | private |
| `Sar` | `ta.sar` | `families/trend.rs:529 ParabolicSar` | private |
| `Supertrend` | `ta.supertrend` | `families/trend.rs:657 Supertrend` | private |
| `Vwap` (`update(src, vol, reset) -> (vwap, stdev)`) | `ta.vwap` | `families/trend.rs:875 Vwap` | private |
| `Cross` (stateful) | `ta.cross/crossover/crossunder` | `ta::crossed_over/crossed_under` (stateless on (prev, cur) pairs) | public, different shape |
| `Ma` enum, `MA_TYPES` | not used by Pine | `families/ma.rs:289 Average` | n/a |

**Joseph's `Study` contract differs** (joseph: crates/indicators/src/study.rs:219-249):

| | OpenTern series | Joseph indicators |
|---|---|---|
| Step | `step(&Ctx, &mut Out)` | `update(&Bar) -> Step`, `update_with(&Bar, &[Option<Bar>])` |
| Forming bar | the `Instance` clones state (`clone_box`) and re-steps | `checkpoint() -> Box<dyn Study>` |
| Context | `Ctx` per bar (index, session, forming, count, loaded, links) | `Context{interval_ms, time_zone}` once |
| Output | values plus palette index, raw colour, auxiliary colours, bg, bar, past | `Step{values, colors: Option<Rgba>, fill_colors}` |
| Drawings | `drawings::Drawings` (6 kinds, full Pine fields) | `Drawing::{Line, Label, Box, Profile}` (few fields) |
| Bar | `time` | `time_ms` |
| `PlotStyle` | 17 variants | 8 variants |

Both use the same `Rgba` 0xRRGGBBAA layout (joseph: spec.rs:11-23).

Recommendation: port `series::ta` as Joseph `ta`. Promote the private family structs to
`pub` in `joseph-indicators::ta` (deduplicating Vwma, Cci and Average), and add
`TrueRange::with_na` and a stateful `Cross`. The Pine natives can then call one primitive
set shared with the built-ins. That keeps "Pine script equals built-in, bar for bar", which
is OpenTern's own conformance claim (sources.rs:1-4).

### 1.5 `opentern-engine`

| File | Lines (non-test / total) | Used by | Internal needs |
|---|---|---|---|
| `broker.rs` | 1,669 / 2,140 | **pine** (`strategy.*`) and host | core `Bar`, serde, serde_json |
| `report.rs` | 368 / 480 | host (Strategy Report, quant `Summary`) | `broker::{Broker, Trade}`, `Bar` |
| `quant/mod.rs` | 294 / 354 | host (Lab) | `Broker`, `Report`, `Bar`, serde |
| `quant/optimize.rs` | 371 / 545 | host | `gp`, rayon |
| `quant/gp.rs` | 146 / 172 | optimize (Bayesian) | none |
| `quant/walkforward.rs` | 202 / 279 | host | optimize |
| `quant/montecarlo.rs` | 182 / 245 | host | `Trade`, rayon |
| `quant/portfolio.rs` | 176 / 219 | host | `report::{excursions, monthly_returns_at, sharpe_sortino}` |
| `quant/export.rs` | 169 / 219 | host (CSV) | result types |
| `alerts.rs` | 429 / 582 | host (alert model, `Watch::feed`, `fill_message`) | core `Symbol` |
| `paper.rs` | 638 / 862 | host paper trading (**not Pine**) | none |

- **Broker** (broker.rs:1-13, 464-1669):
  - It is driven by `open_bar`, then the script, then `close_bar`, with a resumable intrabar
    path for `calc_on_order_fills`.
  - `Props` (broker.rs:35-76) carries the `strategy()` arguments: capital, qty type,
    pyramiding, commission, slippage, margin, `process_orders_on_close`,
    `calc_on_every_tick`, `min_qty`, `nearest_exit` (v6), `close_any`, `limit_ticks`.
  - Outputs are `lots`, `trades`, `fills` (for chart marks), `equity`/`equity_hi`/`equity_lo`
    and `position` per bar, max drawdown and run-up, margin calls and `risk`.
  - It is serde-serialisable, which matters for a server: it can be persisted or returned as
    JSON.
- **Minimal engine subset for the Pine crate: `broker.rs` + `lib.rs`, about 1,680 lines.**
- For the Strategy Report and Lab, add `report.rs` and `quant/` (about 1,910 lines).
  `alerts.rs` and `paper.rs` overlap existing Joseph modules
  (joseph: crates/market-engine/src/alerts, crates/execution-core/src/paper.rs) and should
  not be ported.

### 1.6 `opentern-core`

| Module | Lines (non-test) | Needed by | Notes |
|---|---|---|---|
| `model.rs`: `Bar`, `Unit`, `Timeframe` (parse/label/millis/is_intraday), `AssetKind`, `Symbol` | ~240 of 661 | pine, series, engine | the rest is symbol lists (indices, futures, B3) |
| `bartime.rs` | 147 | pine | uses `calendar::{session_times, last_close_in, Market}` and thread-local memo caches (bartime.rs:94-116) |
| `calendar.rs` | 886 | pine (via bartime and directly) | `Market::{of, from_parts, tz}`, `us_holidays`, special sessions, `us_extended`, `closes_at`, `state` |
| `venue_days.rs` | 967 | calendar | static holiday tables for 13 exchanges (Tokyo … São Paulo) |
| `store`, `db`, `net`, `transfer`, `handoff`, `nearby`, `relay`, `update`, `secrets`, `economy`, `b3*`, `fuzzing` | — | **not needed** | desktop persistence and networking |

**Minimal core subset: about 2,240 lines** (model types, bartime, calendar, venue_days).
`calendar.rs` and `venue_days.rs` (1,853 lines) can be replaced by an adapter over
Joseph's own exchange calendar (joseph: crates/market-core/src/calendar.rs). Pine only asks
four questions:

- a local day's session open and close (`session_on`)
- the last close in a span (`last_close_in`)
- the US extended-hours phase (`us_extended`)
- whether a time is a session close (`closes_at`)

### 1.7 Totals

| Port set | Lines |
|---|---|
| `crates/pine` (non-test) | 16,916 |
| series: study, ta, drawings, color | ~2,700 |
| engine: broker | ~1,680 |
| core: model types, bartime (+ calendar/venue_days, or a Joseph calendar adapter) | ~390 (+1,850) |
| **Engine only** | **~21,700 – 23,500** |
| + report + quant (Strategy Report and Lab) | +~1,910 |
| + conformance corpus and oracles (`pine/tests`) | test assets, strongly recommended |

---

## 2. Host integration of each Pine use case (`crates/app`)

### 2.0 Host–engine API at a glance

| Call | Signature / type | Ref |
|---|---|---|
| Compile | `opentern_pine::compile(src, file, Env) -> Result<Script, Error{line, message}>`. Runs on a scoped thread with a 32 MB stack | pine/lib.rs:368-379 |
| `Env` | `tickerid, description, mintick, currency, kind, min_qty, timezone, libraries: Vec<(title, src)>, feeds: Feeds` | pine/lib.rs:222-242 |
| `Feeds` | `Arc<RwLock<HashMap<"SYM|tf", Arc<Vec<Bar>>>>>`, shared between the app and every script | pine/lib.rs:244-251 |
| `Script` | `meta() -> &'static Meta`, `kind() -> Indicator/Strategy/Library`, `strategy_props() -> JSON`, `with_props(JSON)`, `factory() -> Factory`, `study(&Inputs) -> PineStudy`, `alert_conditions()` | pine/lib.rs:306-365 |
| `PineStudy` (via `Instance::latest_state()` and a downcast) | `error()`, `logs()`, `alerts() -> &[Alert{bar,time,message,title,freq}]`, `broker()`, `drawings()`, `wanted()`, `read_feeds()`, `variables()`, `values()`, `run(bars, tf) -> Output` | run.rs:1483-1640 |
| Editor helpers | `completions()`, `library_title(src)`, `parse_timeframe`, `timeframe_string`, `parse_input_time` | pine/lib.rs:45-269, 395-411 |

The app wraps Pine and the other in-process languages (Luau, JS, TS from `crates/script`)
behind one `Compiled` enum (pine_host.rs:27-69). Python runs out of process as an
"external" `Instance` whose outputs the app writes in (scripting.rs:1-4; study.rs:1218-1226).

### 2.1 Indicators on the chart (overlay and pane)

**Data flow**

1. **Add.** `add_script(file)` → `start_script` (scripting.rs:535-593). This checks the path
   stays inside the scripts folder, pushes a `ScriptRun` (scripting.rs:62-94) and calls
   `compile_on_chart`.
2. **Compile.** `compile_on_chart` (pine_host.rs:217-293):
   - Reads the source (bundled `@opentern/…` sources or a file on disk, sources.rs:30-36).
   - Builds `Env` through `pine_env_for(symbol)`: syminfo plus libraries plus the shared
     feeds (pine_host.rs:183-189).
   - Calls `compile`.
   - If the source fails to compile, the last good study keeps running and the error is
     shown. A script that never compiled gets a placeholder legend row with an empty
     `Meta` (pine_host.rs:243-253, 367-397).
   - Strategies get `with_props(overrides)` (pine_host.rs:264-269). Libraries are refused
     (pine_host.rs:271-275).
3. **Attach.** `attach_script` (pine_host.rs:310-362) creates
   `Instance::with_factory(meta, inputs, factory)`. Inputs come from the saved layout, the
   existing study, the confirmed dialog, or the defaults.
   - If the study is already on the chart: `replace_instance` when the placement is
     unchanged, or `lift_study` plus `add_instance_as` when it moves between overlay and
     pane.
   - The study uid is kept, so links stay valid.
4. **Overlay vs pane.** `Meta.placement` is set from `indicator(overlay=…)`
   (compile.rs:934). A plot with `force_overlay` is painted on pane 0 whatever pane its
   study is in (study.rs:466-472; ui.rs:1366-1371).
5. **Run.** `Chart::run_study(i, full)` (chart/mod.rs:1070-1120):
   - A full run (new history, inputs or code) goes to the study pool as a `jobs::Work`
     (meta, inputs, factory, links, `Arc` bars and sessions, tf, `last_forming`).
   - Otherwise the study is stepped in place with `update_with_last`.
   - The order of study runs follows the link dependencies (`study_order`, `refresh_readers`).
6. **Result.** `poll_jobs` runs every frame (chart/mod.rs:1441-1495). It swaps in the
   finished `Instance` only if the bars it ran on still fit (`jobs::fits`, jobs.rs:161-164),
   then steps it over the ticks that came in meanwhile. A panic marks the study `crashed`.
7. **Errors and logs.** `after_pine_run` (pine_host.rs:420-454) reads `error()` and `logs()`
   from `latest_state()`. The precedence is compile error, then crash, then runtime error.

**Threading and limits**

| Item | Value | Ref |
|---|---|---|
| Study pool | rayon, cores−1 threads clamped to 1..8, 32 MB stacks, named `study-N` | jobs.rs:21-31 |
| Cancellation | a newer job drops the older one: `Drop` sets an `AtomicBool`, checked every 64 bars | jobs.rs:94-98; study.rs:1321 |
| Built-ins on the pool | from 5,000 bars (`BUILTIN_BARS`) | jobs.rs:61-68 |
| Ops per bar | `MAX_OPS = 5,000,000` loop iterations | run.rs:28 |
| Fill recalculations | `MAX_FILL_EXECUTIONS = 10,000` | run.rs:30 |
| `max_bars_back` dynamic history | `DYN_HIST = 5000` | compile.rs:23 |
| Drawing caps | `max_lines/labels/boxes_count` 1..500 (default 50); `max_polylines_count` 1..100 | compile.rs:4075-4078 |
| Chart history | the hub's first load is 5,000 base bars; older bars arrive through `Request::More` | data/src/hub.rs:23,1118-1127 |

**Persistence**

- Each chart study is saved in the layout as `SavedStudy{id: "pine:<path>", inputs, look:
  StudyLook, visible, pane, uid}` (chart/mod.rs:437-449). `StudyLook` holds per-plot
  `PlotLook{visible?, colors, width?, style?}`, hlines, fills, `labels_on_scale`,
  `precision` and per-unit visibility (chart/style.rs:517-597).
- Layouts and workspaces live in SQLite (`opentern.db`).
- On load, `sync_scripts` restarts the scripts listed in `pending_scripts` and recompiles
  them (scripting.rs:598-607).
- File and environment changes are polled once per second per script: mtime plus an
  `env_key` hash of syminfo and every library source (pine_host.rs:196-209, 401-417).

### 2.2 Inputs dialog and interactive time/price inputs

- **Dialog.** `dialogs/study.rs` has Inputs, Style and Visibility tabs. Edits preview live
  and Cancel restores the previous state (study.rs:1-3).
  - Controls are built per `InputKind` (study_inputs.rs:174-268): int/float steppers, price
    precision, source dropdown including links to other studies' plots, timeframe and
    session editors, date/time picker in the chart's and the exchange's time zone, symbol
    search, colour picker, choice lists.
  - Rows follow `group`, `inline` and `tooltip`, and are greyed out by `active`
    (`InputCondition`) (study_inputs.rs:39-166).
- **Contract.** Every change calls `Chart::set_inputs(uid, &Inputs)` (chart/mod.rs:1363-1388).
  That runs `Instance::with_inputs`, then a full `run_study`, then `keep_shown`: the old
  output stays up until the job returns. It then re-runs the studies that read this one,
  and lets hlines driven by inputs follow `Study::levels()`.
- **Confirm on add.** If any input has `confirm=true`, adding the script opens
  `ConfirmInputs` (pine_host.rs:276-290). `attach_confirmed_pine` attaches it with the
  chosen inputs (pine_host.rs:295-308).
- **Interactive markers** (chart/input_markers.rs):
  - Every `input.time` and `input.price` becomes a chart marker. A time and a price input
    that share a `group` and `inline` form one `Point` marker (input_markers.rs:33-63).
  - On add, confirm inputs are placed by clicking: `start_confirm` (input_markers.rs:226-249)
    walks the steps and `capture` turns a pointer position into `Value::Text(ms)` or
    `Value::Float(price)`, with an optional magnet to OHLC (input_markers.rs:112-126).
  - Dragging calls `chart.set_inputs` on every move, so the script re-runs while the marker
    is held (input_markers.rs:381, 452).
  - Positions come back from `parse_input_time`, which also accepts legacy exchange-local
    text (pine/lib.rs:263-269).
- **Persistence.** Inputs are stored in `SavedStudy.inputs` as serde JSON. Times are
  millisecond strings.

### 2.3 Strategies: broker emulator and Strategy Report

**Engine side**

- `PineStudy::new` builds `Broker::new(Props::from_json(prog.props, mintick, mincontract))`
  (run.rs:1525-1531). `strategy.*` natives submit `Order`s (natives/strategy.rs:7).
- `last_bar_forming(symbol, tf, bars, replaying)` (strategy.rs:116-134) uses the calendar to
  decide whether a Pine strategy's last bar is still forming. It drives `last_forming` in
  `run_study` (chart/mod.rs:1072-1073). `settle()` runs waiting strategies once the clock
  passes the bar's end, even without a new tick (chart/mod.rs:1710-1736).

**Report**

- `refresh_strategies()` runs every frame but recomputes only when
  `(data_version, changed, Python out_seq, forming)` changes (strategy.rs:257-269).
- For each strategy it builds `StrategyRun{uid, name, broker, report: Report::new(&broker,
  &bars), curves: equity::Curves::new(..)}` (strategy.rs:18-24, 293-301). This runs on the
  UI thread.
- The report has six tabs (Overview, Performance, Trades analysis, Ratios, List of trades,
  Properties), reading `Report` fields, `broker.trades` and `broker.props`
  (strategy.rs:440-470, 806-1102).

**Chart marks**

- `strategy::marks(&Broker) -> TradeMarks` covers fills (reversals merged through
  `reversal_close`), entry→exit links and the open position (strategy.rs:218-252).
- They are painted by `draw_trades` after all overlay studies (ui.rs:1373-1375, 3164+).
- The equity panel is `equity::Curves` (equity.rs:61-414). Clicking a bar scrolls the chart
  to it.

**Properties**

- `dialogs/strategy_props.rs` edits `Props`. It saves `p.diff_json(base)` under the settings
  key `strategy_props:<file>` and recompiles every chart copy of the script, which reapplies
  `with_props` (strategy_props.rs:29-58, 149-152).
- The mark style is saved under `strategy_mark_style:<file>`. The report's start and colours
  are saved under `report_start` and `report_colors`.

**Export**

- `trades_csv` writes TradingView columns, with formula injection neutralised through
  `quant::export::cell`, to `<data>/exports/<name> trades.csv` (strategy.rs:488-549).

**Other languages**

- Luau and JS use their own `ScriptStudy::broker()`.
- Python's order intents are replayed through a fresh `Broker` (strategy.rs:97-104, 153-210).

### 2.4 Strategy Lab (`lab.rs`)

| Mode | Engine call | Bars | Threads / limits | Ref |
|---|---|---|---|---|
| Optimizer | `optimize(&Setup{params, method: Grid/Random/Bayesian, objective, min_trades, seed 42}, &bars, &runner, &Progress) -> Outcome{trials, cancelled}` | the active chart's bars (`Arc` clone) | rayon global pool; `MAX_GRID = 50,000`; trials 10–5000 in the UI, 150 default; Bayesian batches of min(cores, 8) | lab.rs:402-471; optimize.rs:18,129-148,264 |
| Walk-forward | `walk_forward(&WalkSetup{optimize, in_sample 500, out_sample 100, anchored}, …)` | chart bars | per-window plan ≤ MAX_GRID; cancel per window | lab.rs:473-484; walkforward.rs:68-185 |
| Monte Carlo | `monte_carlo(&trades, initial_capital, &McSetup)` on the **current report's** trades | none (no re-run) | 10–100,000 runs, rayon; **ignores Progress, cannot be cancelled** | lab.rs:485-491; montecarlo.rs:130-145 |
| Portfolio | recompiles the script **for each symbol**, `with_props({initial_capital: cap/n})`, then `portfolio::combine(&[Leg])` | `Request::Fetch` per symbol, `port_bars` clamped to 100..20,000 (default 2000) | rayon `into_par_iter` | lab.rs:497-607; portfolio.rs:72 |
| Export | `optimizer_csv`, `walk_forward_csv`, `monte_carlo_csv`, `portfolio_csv`, or JSON | — | writes to `<data>/exports/` | lab.rs:701-732; export.rs |

- **Runner closure.** `runner(target, params) -> impl Fn(&[PValue], &[Bar]) ->
  Option<Broker> + Sync` builds `Instance::with_factory`, calls `recompute_with_last`, then
  `closed_broker`, all under `catch_unwind` (lab.rs:216-234, 1932-1946).
- **Job.** One `std::thread` named `lab`, an `Arc<Progress>` (atomic cancel, done and total
  counters) and an mpsc `Done`, polled each frame (lab.rs:427-448, 631-686).
- **Persistence.** `LabSetup` is stored as JSON in the settings key `lab` (lab.rs:81-117,
  300-318). Results are kept in memory only.
- **Apply best** calls `chart.set_inputs` (lab.rs:689-699).
- **Gaps:**
  - Python strategies are refused (no factory).
  - The portfolio `Env` drops `feeds`, so `request.security` returns `na` there
    (lab.rs:369-375).
  - The global rayon pool has the default stack, not 32 MB. Deeply nested scripts may
    overflow it. This is inferred, not tested.

### 2.5 Alerts: `alert()`, `alertcondition`, and background alerts

**Engine side**

- `alert(msg, freq)` pushes `Alert{bar, time, message, title: "", freq}`
  (natives/mod.rs:347-361).
- `alertcondition` is queued and its message is filled after the bar
  (run.rs:1450-1462, 1870-1874). The placeholders are `{{close}}`, `{{open}}`, `{{high}}`,
  `{{low}}`, `{{volume}}`, `{{ticker}}`, `{{exchange}}`, `{{interval}}`,
  `{{syminfo.currency}}`, `{{time}}`, `{{timenow}}`, `{{plot_N}}` and `{{plot("T")}}`
  (natives/mod.rs:1155-1185).
- `Script::alert_conditions()` lists the titles for the alert dialog.

**Host model**

- `engine::alerts::Alert` (alerts.rs:253-292) holds symbol, tf, a `Condition::Script{uid,
  study, title: Option}` or `Plot{…}`, `Freq`, message, channel flags, `sym: Symbol`,
  `study_spec: StudySpec{id: "pine:<file>", inputs JSON}` (so the alert can run with no
  chart), `list` (watchlist, up to 100 symbols) and `failures`.

**Evaluation**

- `App::poll_alerts` runs every frame (alerts.rs:1116-1149).
  - If the study is on the active chart, it reads the chart `Instance`.
  - Otherwise `Watcher::probe` builds its own `Instance` from `StudySpec` through
    `pine_host::instance_for_file` (watcher.rs:193-346; pine_host.rs:143-175).
- `script_alerts(&Instance)` returns `(time, message, title)` from `latest_state()`, which
  includes the forming bar (watcher.rs:349-366).
- `Alerts::evaluate` (alerts.rs:546-638):
  - Filters by title.
  - Skips forming-bar alerts for `OncePerBarClose`.
  - Dedups on a `seen` set of `(bar_time, message)` per alert and symbol.
  - The first probe only seeds `seen`, so history never fires.
- **Pine's own `freq` is dropped** (watcher.rs:355). A message that changes on every tick
  re-fires within the same bar. `seen` and the engine's `g.alerts` grow without bound. All
  three observations come from reading the code; none was tested.

**Delivery**

- An `alert-delivery` thread reads a crossbeam channel. Channels are sound, OS notification,
  webhook (JSON or text), Telegram and SMTP e-mail (alerts.rs:145-420).
- Failures are recorded per channel in `Alert.failures`. Firings go to `alert_log`, trimmed
  to 2000 rows (core/store.rs:255-315).

**Background (the "daemon")**

- On exit, `alerts_on_exit` spawns the same binary with
  `opentern --daemon --data-dir <dir>`, detached (daemon.rs:75-103; main.rs:138;
  alerts.rs:1185-1194).
- There is no IPC. The app and the daemon coordinate through the lock files `app.lock` and
  `alerts.lock` and the shared SQLite database. The daemon exits within about 200 ms when
  the app takes `app.lock` again (daemon.rs:141-209).
- The daemon runs its own data hub with keychain credentials. `Watcher::sync` opens one
  session per `(symbol, alert.tf)`; ticks call `update_with_last`; resets trigger a full
  recompute through `chart::jobs` (watcher.rs:91-326). Its loop waits on a 250 ms tick or a
  hub wake (daemon.rs:200).
- **Limits:**
  - Python alerts need the app open.
  - `env_of` leaves `feeds` empty and the watcher never fetches `wanted()`, so
    **`request.security` is `na` in background alerts**. This is inferred.
  - The watcher's cache key has no file mtime, so editing a script does not rebuild alerts
    already running. Also inferred.
- **Autostart:** an XDG `.desktop` file, a launchd plist or an HKCU Run key
  (daemon.rs:284-441).
- **Persistence:** SQLite `alerts(id, json)` and `alert_log`; settings `alerts_background`,
  `alerts_at_login` and `alerts_fired_away`; secrets in the OS keychain.

### 2.6 Screener column (`screener.rs`)

- **Definition.** `ScriptCol{script: Builtin(id, plot) | Pine(file, plot), inputs}`, up to 15
  columns (screener.rs:27, 271-316). Plot names come from a cached `pine_meta`, recompiled
  only when the file's mtime changes (screener.rs:966-982).
- **Data.** One `Request::Fetch{tf: setup.tf (default 1D), count: 400}` per symbol
  (screener.rs:19-21, 838-873). Runs happen only on demand: the Run button, the startup
  command or the agent.
- **Run.**
  - `rayon::spawn` puts one task per symbol on the global pool under `catch_unwind`.
  - The script is **recompiled per symbol**, because syminfo is baked in (screener.rs:773).
  - Indicators run `inst.recompute` with every bar final.
  - Strategies run `recompute_with_last(..forming)` and carry the last closed value forward
    (screener.rs:768-795).
- **Value.** The selected plot's last 22 values are kept (`KEEP`). The cell shows the last
  finite value. Filters can be above/below or crossed within 20 bars.
  `PineStudy::alerts()` is not read.
- **Persistence.** `ScreenSetup` is stored as JSON in the settings key `screener`. Rows are
  not stored.

### 2.7 `request.security` and other `request.*`

**Engine side** (natives/security.rs:1-12)

- Each call site × symbol × tf is a **context** with its own state.
- The chart's own symbol at the **same or a higher** timeframe is built from the chart's
  bars (`from_chart`).
- Anything else comes from `Env::feeds`: other symbols, and **every lower timeframe**,
  including `request.security_lower_tf` (`from_feed`).
- A missing feed returns `na` and is recorded in `g.wanted`. The keys are
  `feed_key(symbol_as_written, tf) = "SYM|<tf label>"` (pine/lib.rs:249-251).
- `PineStudy::wanted()` and `read_feeds()` expose the requests (run.rs:1609-1618).
- Also supported:
  - `ticker.new/standard/modify/heikinashi` (natives/mod.rs:793-840)
  - `indicator(timeframe=…)`, which runs on higher bars (`Higher`, run.rs:1494-1503)
  - `request.currency_rate` for the same currency only (natives/mod.rs:826-833)
- No other `request.*` functions (financial, dividends, earnings, economic, seed) appear in
  the natives this study searched. Confirm against the companion inventory.

**Host side** (feeds.rs)

- `request_feeds()` runs every frame. It collects `wanted()` from every chart study and
  sends `Request::Fetch{seq: SEQ_BASE + n, symbol, tf, count}` to the data hub
  (feeds.rs:138-191).
  - The symbol text is resolved against the watchlists through `opentern_data::expr::resolve`
    (feeds.rs:122-134).
  - `count = bars_needed` covers the chart's time span plus 300 bars of warm-up, clamped to
    300..20,000 (feeds.rs:37-45).
- `feed_fetched` calls `store_feed`, which merges by time (feeds.rs:69-117, 197-232):
  - New feed or rewritten history → `CatchUp::Replay`: the reading scripts get a full
    re-run through `set_inputs`.
  - Only new or revised last bars → `CatchUp::Step`: `update_studies` re-steps the forming
    bar.
  - Nothing changed → no action.
  - Only the studies that read that feed are touched (`feed_readers`).
- Feeds in use are refreshed every 60 s (`REFRESH`, feeds.rs:19,174-181), so realtime moves
  in steps of up to a minute. There is no streaming per feed.
- **Persistence:** none. The `Feeds` map lives in memory and is shared by all charts. The
  debugger, Lab portfolio, watcher and daemon run **without feeds**.

### 2.8 Libraries

- `libraries_in(dir)` scans the scripts folder recursively (depth 8). It keeps `.pine`
  files that contain `library(` and maps each through `library_title` to a `(title, source)`
  pair (pine_host.rs:127-138; scripting.rs:343-377).
- The list is passed in `Env.libraries` on every compile path: chart, watcher, debugger,
  Lab, agent `check_script`. The screener passes `Vec::new()` at one site
  (screener.rs:2073).
- **Resolution** (pine compile.rs:1704-1725; libs.rs:5-23):
  1. Bundled libraries match first: `TradingView/ta/1..9` maps to `ta/9`, plus
     `RelativeValue/3`.
  2. Otherwise only the **middle path segment** is matched against library titles. The
     publisher and version in `user/Lib/1` are ignored.
  3. Nested imports are followed. A library importing itself is an error.
- **Cost:** `env_key` hashes every library source once per second per on-chart script, on
  the UI thread (pine_host.rs:196-209, 401-417). A changed library recompiles every
  dependent script.

### 2.9 Editor: highlighting, diagnostics, completion, run and add to chart

- **Highlighting** uses the editor's own character scanner with a hard-coded Pine keyword
  list, not the engine lexer. Results are cached in a 32-entry thread-local cache
  (editor.rs:233-237, 326-458).
- **Diagnostics:** there is **no compile while typing**.
  - Compiles happen on Save, on Run and on an external file change, all on the UI thread
    (editor.rs:925-1004).
  - Errors come from `ScriptRun.error`, which exists only for scripts on the chart.
  - The line number is parsed back out of `"Line N: …"` and gets a squiggle plus a Problems
    row (editor.rs:498-511, 2185-2201, 2344-2514).
- **Completion** (complete.rs:79-205):
  - Sources are identifiers already in the file plus `opentern_pine::completions()`, cached
    in a `OnceLock`.
  - It opens after 2 characters or Ctrl+Space and shows at most 40 items.
  - Function items insert `()`. Parameter names are shown as detail text only; there is no
    signature-help popup.
- **Run / add to chart:** Ctrl+Enter calls `run_script`, which saves the file and then calls
  `add_script`. A script already on the chart is recompiled by the save (editor.rs:952-981).
- **Files:**
  - The scripts folder is a setting, defaulting to `<workspace>/scripts`
    (scripting.rs:382-387).
  - The study id is `pine:<relative path>` (compile.rs:926).
  - Renames rewrite ids in charts, layouts and strategy overrides (scripting.rs:424-501).
  - Built-in Pine sources open read-only and can be copied into the folder (sources.rs;
    editor.rs:688-785).
  - Templates are at editor.rs:137-187.

### 2.10 Debugger and log console

- **Debugger** (debugger.rs:72-212):
  - Runs on a `pine-debug` thread with a 32 MB stack and a cancel `AtomicBool`.
  - Compiles the **unsaved** editor text, using `libraries_in` + `env_of` with **no feeds**.
  - Steps `update_with_last(&bars[..k])` for each k and records `PineStudy::values()` for
    the variables from `variables()` on each kept bar. It keeps at most `MAX_BARS = 20,000`
    bars and stops at the first runtime error.
  - The result is a `Trace{vars, times, values, error}`. The UI has previous/next/last bar
    buttons, a synced crosshair, changed values highlighted and jump-to-line.
- **`log.*`** output is not part of the debugger.
  - `after_pine_run` copies `PineStudy::logs().join("\n")` from the chart study into
    `ScriptRun.log`, which the editor's OUTPUT tab shows (pine_host.rs:420-454).
  - The log is never cleared to empty, and it is skipped while a job is computing.
  - Logs are plain strings. Levels and bar times are not kept as structured fields.
    Confirm against the `log.*` natives.

### 2.11 Realtime ticks and the forming bar

- **`tick_bars`** (chart/mod.rs:1740-1795) folds a tick into the raw bars and, through
  Heikin Ashi or a brick rebuild, into the shown bars. It then marks `studies_due`.
- **`settle`** (chart/mod.rs:1700-1737) calls `run_study(i, false)`, which calls
  `Instance::update_with_last`:
  - Closed bars are stepped once into `committed`.
  - The last bar is stepped on `committed.clone_box()` and kept as `forming`.
  - When the next tick arrives, `carry_bar` copies `varip` state from the previous forming
    clone (study.rs:1302-1385).
- **When the bar closes:**
  - Pine strategies use `last_bar_forming` to decide when the last bar counts as closed.
  - A closed last bar is kept as `last_closed`, so a late revision of that bar can be
    reapplied (study.rs:1044,1324-1331,1378-1383).
  - `calc_on_every_tick` is a broker `Props` flag. Off, a live bar's orders behave as if
    the script ran once at the close.
- **During a full re-run on the pool,** the chart keeps the old output. `poll_jobs` then
  steps the new instance over the ticks that came in meanwhile, and never twice over the
  same forming tick, because `varip` counts runs (chart/mod.rs:1466-1484).
- Studies that read another study's plots are re-run after it (`refresh_readers`).

### 2.12 Replay

- `Replay{full, cut, playing, speed}` (chart/replay.rs:25-36).
- `replay_from(i)` cuts `raw` at bar i and rebuilds, which runs the studies from scratch on
  the shortened history (replay.rs:70-92).
- `replay_step` feeds the next bar through the normal `tick()` path, so studies and
  strategies step bar by bar exactly as they do live (replay.rs:95-106). There are six
  speeds, from 0.1 to 30 bars/s (replay.rs:16-23).
- `last_bar_forming` returns false while replaying (strategy.rs:119-121), so every replayed
  bar is closed.
- Live data that arrives during replay goes into `full`; the chart keeps showing the replay
  (replay.rs:121-145).
- Lower-timeframe `request.security` feeds are **not** cut at the replay point; they keep
  their full history. Lookahead behaviour in replay is therefore not guaranteed. This is
  inferred from `feeds.rs` having no replay awareness.

### 2.13 Agent tools (`claude/tools.rs`, `claude/control.rs`)

- **Transport.** MCP over the Claude Code stdio pipe. The agent's working directory is the
  scripts folder, and it writes `.pine` files with its own file tools. There is no
  write-script tool (process.rs:260-280; mod.rs:1040-1056).
- **Tools** (tools.rs:363-833; control.rs:1501-1644):
  - `list_scripts`
  - `check_script{file}`: compiles with `pine_env()` on the UI thread and returns
    `{ok, kind, title, inputs, plots}` or the error
  - `add_script_to_chart`, `remove_from_chart`, `open_in_editor`
  - `get_chart`: latest values and errors per study, but no logs or variables
  - `strategy_report`: report JSON plus the last 20 trades
  - `strategy_lab{set, run, results, apply, stop}`: waits up to 600 s
  - `screener{scripts…}`: waits up to 180 s
  - `scripting_guide`
- Every message carries an `<opentern_context>` block with each script's error
  (mod.rs:862-902).

### 2.14 Transfer

- A `.opentern` zip holds `manifest.json`, `data/<item>.json` and raw files under
  `scripts/<path>` (core/transfer.rs:1-11, 505-545).
- Items include Layouts, Alerts (with `StudySpec` naming `pine:<file>`), Scripts, Screener
  and Lab, so references survive the move.
- Paths are checked to stay inside the folder. Imported `.py` files must be re-trusted.
  The limits are 1 GiB and 100k entries.
- Device-to-device transfer uses SPAKE2 and ChaCha20-Poly1305 (core/handoff.rs). Joseph's
  multi-tenant model has no direct use for this; it is noted only as an import format.

### 2.15 Use-case summary

| Use case | Host entry | In | Out | Thread | Persisted |
|---|---|---|---|---|---|
| Chart indicator | `compile_on_chart`, `run_study` | src, `Env`, `Inputs`, bars, sessions, links | `Instance.out: Output`, `drawings`, `latest_state` | UI compile; study pool run | layout `SavedStudy` (SQLite) |
| Inputs dialog / markers | `Chart::set_inputs` | `Inputs` | full re-run | pool | `SavedStudy.inputs` |
| Strategy | `refresh_strategies` | `Broker` from state | `Report`, `TradeMarks`, `Curves` | UI | settings `strategy_props:<file>` |
| Lab | `lab_start` | `Runner`, bars, `Setup` | `Outcome`/`WalkResult`/`McResult`/`PortfolioResult` | `lab` thread + rayon | settings `lab`; exports dir |
| Alerts | `poll_alerts`, `Watcher`, daemon | `StudySpec`, bars, ticks | `PineStudy::alerts()` | UI / daemon loop + pool | SQLite `alerts`, `alert_log` |
| Screener | `run_screener` | file, plot, inputs, 400 bars | last plot values | rayon global | settings `screener` |
| `request.security` | `request_feeds`, `feed_fetched` | `wanted()` | `Feeds` map | hub | none |
| Libraries | `libraries_in` | scripts folder | `Env.libraries` | UI | files |
| Editor | `editor.rs`, `complete.rs` | buffer | errors, completions | UI | files |
| Debugger / logs | `debug_script`, `after_pine_run` | buffer, bars | `Trace`, `logs()` | `pine-debug` | none |
| Ticks / forming bar | `tick`, `settle` | ticks | `update_with_last` | UI | — |
| Replay | `replay_from`, `replay_step` | cut bars | normal tick path | UI | — |
| Agent | `claude_tool` | JSON | JSON | UI (+ waits) | — |

---

## 3. Outputs model: what a script produces and how the chart renders it

The host receives three things per study:

1. **`Meta`**: the static declaration, re-resolved from inputs through `PlotSpec::resolved`
   and `FillSpec::visible_with`.
2. **`Instance.out: Output`**: per-bar columns.
3. **`Instance.drawings: Option<Arc<Drawings>>`**: the objects as they stand after the last
   bar, forming bar included.

The host's own per-study overrides live in `StudyLook`.

### 3.1 Per-bar columns (`Output`, study.rs:913-924)

| Column | Type | Meaning |
|---|---|---|
| `plots[p][i]` | f64 | value; NaN = `na`. Infinity is stored as NaN |
| `colors[p][i]` | u8 | index into the plot's palette (`PlotSpec.colors`, which the user can restyle) |
| `raw[p][i]` | u32 0xRRGGBBAA | colour computed by the script; **0 = use the palette**; `INVISIBLE = 0xFFFF_FF00` for an `na` colour (run.rs:32) |
| `auxiliary[p]` | `Option<Vec<[u32; 2]>>` | `[plotchar/plotshape text colour or candle wick, candle border]`; present only when declared |
| `fills[f][i]`, `fill_raw[f][i]` | u8, u32 | fill palette index or raw colour |
| `bg[i]`, `bar[i]` | u32 | built-in background and bar colour (Pine uses `Background`/`BarColor` plots instead) |

Colour rule when painting: `raw != 0 ? raw : palette[colors]`, drawn only if alpha ≠ 0
(ui.rs:342-350). Transparency follows Pine's `color.new(c, t)`:
`alpha = round((100 − t) × 255 / 100)` (color.rs:14-20).

### 3.2 Plot declarations (`PlotSpec`, study.rs:405-495)

- **Fields:** `title`, `style`, `colors` (a palette of named colours), `width`, `offset`
  (fixed or driven by an input), `visible`, `base` (`histbase`), `shape: ShapeSpec{kind,
  location, text, size_px}` and `options: PlotOptions`.
- **`PlotOptions`:** `display`, `trackprice`, `join`, `editable`, `show_last`, `format`,
  `precision`, `force_overlay`, `linestyle`, `arrow: ArrowSize{min,max,up}`, `character`,
  `auxiliary_colors`, and `inputs` (closures that re-resolve the spec from inputs).

| Pine call | Compiled to | Rendered by |
|---|---|---|
| `plot(style=line)` | `Line`: bridges `na` gaps | ui.rs:2905-2962 polyline, with `linestyle` |
| `style_linebr` | `LineBr`: breaks at `na` | same |
| `style_stepline`, `_diamond`, `_br` | `StepLine`, `StepLineDiamond`, `StepLineBr` | same; diamonds at value changes (ui.rs:2943) |
| `style_histogram`, `style_columns` | `Histogram`, `Columns`, from `base` | ui.rs:2963-2987 |
| `style_area`, `style_areabr` | `Area`, `AreaBr`: filled to `base` | ui.rs:2988-3037 |
| `style_circles`, `style_cross` | `Circles`, `Cross`; `join=true` connects them | ui.rs:2901-2904, 3038-3052 |
| `plotshape` | `Shape` with `ShapeKind` (triangle, arrow, circle, cross, xcross, diamond, square, label up/down, flag), `Location` (above/below bar, top, bottom, absolute), text, size | ui.rs:3120-3160 `draw_shape`. Away from the price, the shape marks a non-zero value |
| `plotchar` | `Shape` with `ShapeKind::Char` and `options.character` | same |
| `plotarrow` | **two** `Shape` plots, `"<title> up"`/`"<title> down"`, with `ArrowSize{min, max, up}`; length is proportional to \|value\| (compile.rs:4594-4668) | ui.rs:3122-3141 `draw_plot_arrow` |
| `plotcandle` | **four** plots: `Candle` (opens) + 3×`Hidden` (high, low, close); `auxiliary` = wick and border (compile.rs:4780-4818) | ui.rs:3054-3118 |
| `plotbar` | `OhlcBar` + 3×`Hidden` | same (tick marks) |
| `bgcolor` | a `Background` plot with its own title, palette, `offset`, `show_last`, `display` and `force_overlay` (compile.rs:4670-4728) | `draw_bg`: a full-height band per bar, behind everything; translucent layers stack (ui.rs:352-385) |
| `barcolor` | a `BarColor` plot | `bar_override`: recolours the chart's own candles; the last study wins, from any pane (ui.rs:386-410) |
| `hline` | `HLineSpec{title, value, color, style, width, visible, editable}` (study.rs:497-508); `Study::levels()` lets inputs move it | drawn after the fills, across the pane (ui.rs:2837-2847) |
| `fill` | `FillSpec{between: Plots(a,b) or HLines(a,b), colors, visible/visibility, gradient: Option<[top_plot, bottom_plot]>, fill_gaps, show_last, editable}` (study.rs:510-557) | ui.rs:2760-2836: a quad mesh per bar pair; gradient fills read hidden top and bottom plots and their colours |

### 3.3 Display flags, overlay and formats

- **`Display` bitmask** (study.rs:345-379): `NONE=0`, `PANE=1`, `STATUS_LINE=2`,
  `DATA_WINDOW=4`, `PRICE_SCALE=8`, `ALL=15`.
  - `StudyView::plot_shown(p, target)` decides each surface (chart/mod.rs:184-188).
  - The user's Style-tab tick overrides the script's display with ALL or NONE, unless the
    plot is `editable=false` (style.rs:536-544).
  - `input.*(display=…)` sets `InputDisplay::Mask`, which chooses whether an input's value
    appears in the status-line or Data Window title (study.rs:137-204).
- **`force_overlay`** applies to plots, `bgcolor` and candles (`PlotSpec::pane` → 0,
  study.rs:466-472). For drawings (`label.new`, `line.new`, `box.new`, …) the argument is
  **accepted and ignored**: the `Drawings` structs have no such field, and drawings are
  painted only on the study's own pane (natives/draw.rs:216,230,251; ui.rs:3157-3162).
  `text_font_family`, `text_formatting` and `text_wrap` are dropped the same way.
- **`format` / `precision`:** `Format::{Price (symbol tick), Fixed(d), Percent(d), Volume
  (K/M)}`. The plot's own format beats the study's (study.rs:483-494, 603-613).
- **`show_last`** limits the bars shown (`shows_source`, study.rs:474-481). **`offset`**
  shifts the plot by `plot_offset` bars (chart/mod.rs:190-195).
- **`trackprice`** draws a dotted horizontal line at the last value (ui.rs:284-293,
  2883-2900).
- **Price-scale labels** show the last value per plot when `labels_on_scale` is on and the
  plot has `PRICE_SCALE`. Offset plots are skipped (ui.rs:1590-1620).
- **`Placement::Bottom`** draws into the bottom fifth of pane 0 on its own scale (volume)
  (ui.rs:1335-1355).

### 3.4 Drawings (`series/drawings.rs`, painted by `chart/scripted.rs`)

| Object | Fields carried to the chart |
|---|---|
| `Label` | `x`, `y`, `xloc` (BarIndex/BarTime), `yloc` (price/abovebar/belowbar), `text`, `style` (`label_*` without the prefix), `color`, `textcolor`, `size` (tiny..huge, auto or points), `textalign`, `tooltip` |
| `Line` | `x1`, `y1`, `x2`, `y2`, `xloc`, `extend` (none/left/right/both), `color`, `style` (solid/dotted/dashed/arrow_left/right/both), `width` |
| `PineBox` | `left`, `top`, `right`, `bottom`, `xloc`, `border_color`, `border_width`, `border_style`, `extend`, `bgcolor`, `text`, `text_size`, `text_color`, `text_halign`, `text_valign` |
| `Table` | `position` (9 anchors), `columns`, `rows`, `bgcolor`, `frame_color`, `frame_width`, `border_color`, `border_width`, `cells` (row-major `TableCell{text, width, height, text_color, text_halign, text_valign, text_size, bgcolor, tooltip}`), `merged` ranges |
| `Linefill` | resolved copies of both `Line`s and a `color` |
| `Polyline` | `points: Vec<(x, price)>`, `xloc`, `curved` (Catmull-Rom), `closed`, `line_color`, `fill_color`, `line_style`, `line_width` |

- `NO_X = i64::MIN` marks an `na` x; such an object is not drawn.
- `shift_bars` and `map_times` keep coordinates aligned when history is prepended or for
  daily stamping (drawings.rs:136-197). For daily and longer intervals, `PineStudy::drawings`
  maps bar-time x to the session open (run.rs:1596-1606).
- **Paint order inside a study**, after its plots: linefills → boxes → polylines → lines →
  labels → tables. Tables are anchored to the pane rectangle (scripted.rs:58-110).
- Text sizes in points: tiny 8, small 10, normal and auto 12, large 16, huge 24
  (scripted.rs:20-29).
- Drawing counts are capped by the `max_*_count` limits (compile.rs:4075-4078). The oldest
  objects are removed by the heap; see the companion study.

### 3.5 Z-order on a pane

Main pane, from back to front (ui.rs:1335-1381):

1. `Placement::Bottom` studies (volume), on their own scale
2. every study's `bgcolor` bands (`draw_bg`)
3. extended-hours shading, target band
4. the main series, with `barcolor` overrides applied
5. compare symbols, volume-profile overlays
6. each overlay study, in chart order, plus plots from pane studies that use
   `force_overlay`. **Within one study:** fills → hlines → plots in declaration order →
   that study's drawings.
7. strategy trade marks
8. corporate events, paper-trading lines

Sub-panes (ui.rs:1384-1404) follow the same pattern: `bgcolor`, then compares, then
studies.

`explicit_plot_zorder` and `behind_chart` are **accepted and ignored** (compile.rs:4010,
4020). No per-plot z-index exists; declaration order is the z-order.

### 3.6 Status line and Data Window

- **Status line** (ui.rs:4229-4245):
  - Shows the study title, with input values filtered by `InputSurface::StatusLine`, and
    one value per plot with `STATUS_LINE` that is not colour-only.
  - Values are formatted by `PlotSpec::format`; a missing value shows as `—`.
  - The value is coloured with the **palette** colour of that bar. The raw script colour
    is not used.
  - The bar index is the hovered bar or the last bar. A spinner shows while a pool job has
    run for more than 150 ms.
- **Data Window** (objects.rs:186-215):
  - Shows the bar's OHLCV and change, then for each study the title (with
    `InputSurface::DataWindow` inputs) and one row per plot with `DATA_WINDOW`.
  - Values are formatted by `Format` and read at the hovered bar through `plot_source`,
    which honours `offset` and `show_last`.
  - `Background`, `BarColor` and `Hidden` plots are excluded through `colors_only()` or
    their display flags. The extra series of `plotcandle` (`Hidden` style) still appear if
    their display includes Data Window.

### 3.7 What Joseph's chart contract must carry (derived)

Per study, once:

- The `Meta` equivalent: `placement`, `format`, and for each plot its title, style,
  palette, width, offset, base, shape, display mask, `force_overlay`, `trackprice`, `join`,
  `show_last`, `format`/`precision`, linestyle, arrow sizes, character, `editable`.
- `hlines`.
- `fills`, including gradient and `fill_gaps`.
- `inputs`, including group, inline, tooltip, display mask, `active` rule (as data, not
  closures) and confirm.

Per bar, column-major and delta-friendly:

- the value
- palette index or raw RGBA (0 = palette)
- auxiliary colours (two) where declared
- fill palette index or raw colour

Drawings:

- the six object kinds with the fields in §3.4
- a stable object id is needed for incremental updates; OpenTern re-sends the whole
  `Drawings` every step

Strategy:

- fills, trades and position (`TradeMarks`)
- the equity curve
- the `Report`

Diagnostics:

- compile error (with line), runtime error, logs, alerts

Joseph's current Python `ScriptVisual.kind` (joseph:
joseph-market-engine/src/joseph/scripts/models.py:555-583) already names line, polyline,
box, label, table, fill, hline, linefill, barcolor, bgcolor, shape, candle and bar. But
`PlotSeries` (models.py:446-457) carries only name, value and colour per point, with a cap
of 5,000 points. It lacks palette and style metadata, auxiliary colours, display masks and
`force_overlay`. Joseph's `indicators::PlotStyle` has 8 variants against Pine's 17.

---

## 4. Porting plan inputs

### 4.1 Minimal crate set to port

| New Joseph crate or module | From OpenTern | Lines | Notes |
|---|---|---|---|
| `joseph-pine` | `crates/pine/src` (all non-test) + `pine/tests` corpus and oracles | 16,916 + tests | rename `opentern_*` imports; MIT licence, keep attribution and the trademark note (pine/lib.rs:11-12) |
| `joseph-indicators::{study_rt, ta, drawings, color}` (or a `joseph-series` crate) | series `study.rs`, `ta.rs`, `drawings.rs`, `color.rs` | ~2,700 | merge `ta` with Joseph's `ta` (§1.4); keep the `Instance` runtime as the stepping contract for Pine; add a bridge to Joseph's `Study::checkpoint` model, or adopt `Instance` for both |
| `joseph-pine-broker` (or `execution-core::backtest`) | engine `broker.rs` | ~1,680 | pure and serde; keep it separate from the live OMS |
| `joseph-backtest` | engine `report.rs`, `quant/*` | ~1,910 | a pure library over a `Runner` closure |
| `joseph-pine-calendar` adapter | core `model` types, `bartime.rs` (+ `calendar.rs`/`venue_days.rs`, or an adapter onto `market-core::calendar`) | ~390 (+1,850) | prefer the adapter: one calendar of record |
| not ported | core store/db/net/transfer/handoff/…, engine `paper.rs`/`alerts.rs`, series `builtins`/`profile`, the whole app | — | Joseph has equivalents, or they are desktop-only |

External dependencies: jiff (already used in Joseph), regex, smallvec, serde, serde_json,
rayon. None needs a native library.

### 4.2 Desktop-specific parts that need a server-side equivalent

Joseph is a multi-tenant web service: a Rust Market service, a Python Market service and a
browser Terminal. Each OpenTern desktop piece maps as follows.

| OpenTern desktop piece | Why it can't move as is | Joseph equivalent |
|---|---|---|
| Scripts folder on disk; `pine:<relative path>` ids; mtime polling every second (pine_host.rs:401-417) | per-tenant, no shared FS | a tenant-scoped script store (DB rows with versions), the same as the existing `scripts` API (joseph: crates/market-engine/src/scripts); id = `pine:<script_id>@<version>`; recompile on save events, not polling |
| `libraries_in` scanning the folder; title-only resolution | security and tenancy | library registry per tenant, plus a published or shared namespace; resolve by `owner/name/version` (OpenTern ignores the version) |
| `Env.feeds`: shared in-process `RwLock<HashMap>`, filled by the UI's `request_feeds`, refreshed every 60 s (feeds.rs) | the server must resolve symbols and fetch on its own | a server-side feed resolver over the Market service's candle store and stream: dependencies known before the run, from a compile-time `request.*` scan where possible, else a two-pass `wanted()` loop with a cap; streaming updates instead of a 60 s refresh; entitlement checks per tenant |
| Study pool (rayon, 8 threads, 32 MB stacks) on the desktop | multi-tenant fairness and isolation | a script-runner job queue with per-tenant quotas, per-job CPU and memory limits (the engine is in-process Rust: use worker processes or threads with a watchdog, plus `MAX_OPS`), 32 MB stacks, and cancellation through the existing `AtomicBool` |
| `Instance` stepping on the UI thread per tick | the browser has no engine | the server keeps one `Instance` per (tenant, chart session, study) for live streams, or a stateless "recompute and send the tail" mode; send `Output` deltas (last bar plus changed columns) and full `Drawings` snapshots or diffs over the stream |
| egui painting (chart/ui.rs, scripted.rs) | browser | the Terminal's Canvas 2D chart (joseph: crates/terminal-app) needs renderers for all 17 plot styles, shapes and arrows, candles, gradient fills, the six drawing kinds, tables and z-order (§3) |
| Inputs dialog and interactive markers | browser UI | a Terminal form generated from the `InputSpec` contract. `InputCondition` and `PlotInput` are **Rust closures** (study.rs:151-160, 388-397); the server must evaluate them, or the compiler must export them as data |
| Strategy Report and properties on the UI thread | — | server endpoint `backtest(script, inputs, props, symbol, tf, range) -> {Report, trades, fills, equity}`; overrides stored per tenant and script |
| Strategy Lab (`lab` thread + global rayon) | long jobs, cancellation, quotas | durable async jobs (status, progress, cancel) on the Rust Market service, reusing `quant::Progress`; results persisted for export; Monte Carlo made cancellable |
| Alert evaluation in the app plus `--daemon` with lock files and an OS autostart | no desktop process | server-side alert workers tied to the existing alert outbox (joseph: crates/market-engine/src/alerts, tables `alert_subscriptions` and `alert_outbox`). The worker runs `Instance` per subscription on live bars, dedups with Pine's `freq` (OpenTern drops it), and delivers through the existing channels (e-mail, web push and others) |
| Screener (400 bars, recompiling per symbol) | scale | Market service scans (joseph: crates/market-engine/src/scripts/scans.rs). Compile once per (script, symbol-env); OpenTern recompiles because syminfo is baked in, so better still would be to make syminfo a runtime `Env` field |
| Debugger thread and `log.*` OUTPUT tab | — | a debug-run endpoint that returns `Trace` and structured logs (level, bar, time, text) |
| Editor highlighting and completion | browser | a Terminal Pine language mode (tokeniser in TS, or a Wasm build of `joseph-pine` lexer and parser), a diagnostics endpoint (compile on debounce), and a completion list exported from `completions()` and natives signatures |
| Agent tools over MCP with file tools | multi-tenant | add `check_pine`, `run_pine`, `backtest_pine` and `lab_*` tools to the Market MCP (joseph: crates/market-mcp) with tenant auth |
| Replay (chart-local cut) | — | server-side replay sessions: cut the chart and every requested feed at the replay time, so `request.security` cannot see the future (OpenTern does not cut feeds) |
| `.opentern` transfer | — | an importer for scripts, layouts and alerts into tenant storage (optional) |

### 4.3 Risks

| # | Risk | Detail | Mitigation |
|---|---|---|---|
| R1 | **Conflict with Joseph's migration proposal** | The proposal (joseph: docs/migration/OPENTERN_RUST_MIGRATION_PROPOSAL.md:100,519-526,543) commits to **removing** all Pine Script code, and its scripting surface is Rust/Python only | Needs an explicit decision record (ADR) reversing or scoping that item before any port lands; update the baseline evidence accordingly |
| R2 | Platform vs strategy separation | AGENTS.md bars private strategy and indicator-library content from the platform. The Pine corpus and bundled libraries (`TradingView/ta`, `RelativeValue`, libs.rs) and 87 corpus scripts must be reviewed | Keep the conformance corpus as test assets only, and keep private libraries in tenant storage |
| R3 | Trademark and licence | MIT code, but "Pine Script®" and "TradingView®" are trademarks (pine/lib.rs:11-12) | Keep the notice; use neutral product naming |
| R4 | Sandbox and DoS | The engine runs in process. Limits are `MAX_OPS` per bar, drawing caps and `DYN_HIST`. There is no wall-clock or memory cap, and the 32 MB stack requirement comes from recursion (lib.rs:369-378; jobs.rs:21-22) | Per-job worker isolation with timeouts and memory caps; fuzz the parser (OpenTern has `pine/tests/fuzz.rs`); cap bars and feeds per job |
| R5 | `&'static Meta` leaks | Every compile leaks a `Meta`, and placeholders do too (pine_host.rs:374) | On a long-running server this grows without bound: switch to `Arc<Meta>` before deploying |
| R6 | Closures in the declaration | `InputCondition`, `PlotInput` and `FillVisibility` are Rust closures | They cannot be serialised to the browser; export them as an expression IR or evaluate them on the server for each input change |
| R7 | Feed semantics | Feeds are fetched lazily (`na` on the first pass, then a rerun), merged by index, refreshed every 60 s, and absent in background, debugger and portfolio | Joseph must define a deterministic, prefetching contract, or results will differ between chart, alert and backtest |
| R8 | Two study models | OpenTern `Instance`/`Ctx`/`Out` vs Joseph `Study::update`/`checkpoint`/`Step`, with different `PlotStyle` and `Drawing` sets | Pick one runtime; the Pine port needs the richer one; extending Joseph's contract touches the existing renderers and Python models |
| R9 | `ta` divergence | Joseph's `ta` is a subset; several primitives exist two or three times privately; `TrueRange` lacks `handle_na` | Unify under one public `ta`, then re-run Joseph's TA-Lib parity tests and OpenTern's corpus oracles |
| R10 | Calendar parity | Pine's `time_close`, `barstate.isconfirmed`, session flags and HTF bucketing depend on OpenTern's calendar tables (13 venues plus the US) | The adapter onto `market-core::calendar` must match them; diff tests on session edges |
| R11 | Alert semantics bugs | Pine `freq` ignored, per-tick re-fire with a changing message, unbounded `seen` and `g.alerts` (watcher.rs:355; alerts.rs:546-638) | Fix while porting; bound histories |
| R12 | Fidelity gaps that will surface as "Pine use cases" | Accepted but ignored: `force_overlay` on drawings, `explicit_plot_zorder`, `behind_chart`, `text_font_family`/`text_formatting`/`text_wrap`, `use_bar_magnifier` (logged), `request.currency_rate` across currencies, publisher and version in library imports | List as known gaps or implement; companion studies cover the natives |
| R13 | Payload size | Per-bar columns per plot plus whole `Drawings` snapshots per tick; Joseph's `PlotSeries` caps at 5,000 points | Delta streaming, a column codec, and a server-side window to the visible range |
| R14 | Determinism across services | Python workers, the Rust Market service and the Terminal must agree on bar alignment (`time` = bar open, daily stamped at 00:00 UTC and mapped to the session open) | Make one contract test suite with the corpus oracles mandatory in CI |
