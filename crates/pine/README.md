# joseph-pine

A native Pine Script® v5/v6 engine in Rust: lexer, parser, compiler and a
bar-by-bar interpreter with every non-strategy built-in namespace. It is a
library with no I/O. The Rust Market service links it directly; a later wave
exposes it to the Python Market service through a PyO3 binding.

The engine is ported from OpenTern's `crates/pine` (MIT, commit
`3b1e4d7c026f587837fbf769f6d52d188d778bd6`) together with the parts of its
`series` and `core` crates it needs. It is the wave 1 delivery of
[the Pine and OpenTern parity plan](../../docs/migration/PINE_AND_OPENTERN_PARITY.md);
the specification is in [`docs/migration/opentern-study/`](../../docs/migration/opentern-study/).

Pine Script® and TradingView® are trademarks of TradingView, Inc. This is an
independent implementation written from the public reference manual.

## Architecture

```
source ─► lexer::lines ─► parser::Parser ─► compile ─────────────► Script
          tokens with      ast::Stmt/Expr    slots, constants,     { Program, Arc<Meta> }
          line:column      with spans        per-call-site state,        │
                                             declarations → Meta         ▼
                                                    Instance / PineStudy::step per bar (run)
```

| Module | Role |
|---|---|
| `lexer` | Logical lines of tokens; each token keeps its line and column. Joins wrapped lines (open brackets, trailing operators, indents that aren't a multiple of four, v6 wrapped strings). |
| `parser`, `ast` | Recursive descent into `Stmt`/`Expr` nodes, each with the `Span` of its first token and an `export` flag. Nesting is capped at 512 levels, so hostile input is an error, not a stack overflow. |
| `compile` | Resolves names to frame slots, folds constants, gives each stateful built-in call and each user-function call site its own state, compiles libraries, `request.*` bodies (with `slice`) and the declarations into the study `Meta`. |
| `run` | The tree-walking interpreter (`X::eval`, `X::stmt`), frames with per-slot history rings, `G` (the running state), `PineStudy`. |
| `instance` | `Instance`: Pine's execution model over history, the forming bar and its ticks (commit, rollback, `varip` carry). |
| `heap` | Arrays, maps, matrices, user types and drawings behind handles, with mark-and-sweep collection between bars and per-kind drawing limits. |
| `natives` | Built-ins: `mod.rs` (core, `math`, `str`, `color`, `input`, time, `syminfo`, `barstate`, `ticker`, `log`, `alert`, …), `ta.rs`, `collections.rs` (`array`, `map`, `matrix`), `draw.rs` (drawings and `chart.point`), `security.rs` (`request.security*`), `strategy.rs` (the seam). |
| `ta` | Pine-exact `ta` primitives (see below). |
| `study`, `drawings`, `color`, `bar` | The Joseph-owned, serde-serializable output model. |
| `host`, `calendar` | The host interface. |
| `libs` (MPL-2.0) | The bundled `TradingView/ta/9` and `TradingView/RelativeValue/3` libraries. |

### Execution model

Each closed bar is stepped once into the committed state. The forming bar is
stepped on a copy of it on every tick and thrown away; `var` therefore rolls
back, plain variables recompute, and `varip` variables (scalars, arrays, maps,
objects and `varip` fields of objects) are carried from the previous tick.
`barstate.isnew` is true only on a bar's first run. Histories grow only on
bars where a slot is set, so a function's locals keep history per call site,
as in Pine.

## Host interface

A Joseph service supplies everything through `Env` (built once per symbol and
script) and the `Host` trait:

```rust
use joseph_pine::{compile, Env, Inputs, MemoryHost, SymbolInfo, Timeframe, Unit};
use std::sync::Arc;

let host = Arc::new(MemoryHost::new()); // or the service's own `impl Host`
let env = Env::new(SymbolInfo { tickerid: "NASDAQ:AAPL".into(), kind: "stock".into(),
                                timezone: "America/New_York".into(), ..Default::default() })
    .with_calendar(Arc::new(joseph_pine::ExchangeCalendarAdapter::new(
        &joseph_market_core::calendar::XNYS, true)))
    .with_host(host);
let script = compile(source, "my-script", env)?;
for r in script.requests() { /* prefetch r.symbol at r.timeframe */ }
let mut run = script.instance(&Inputs::default());
run.recompute(&bars, Timeframe::new(1, Unit::Hour), /* last bar forming */ true);
run.update(&bars_with_new_tick, Timeframe::new(1, Unit::Hour), true);
let (out, drawings, alerts, logs) = (run.output(), run.drawings(), run.alerts(), run.logs());
```

| Need | How it reaches the engine |
|---|---|
| Bars, the forming bar and ticks | `Instance::recompute` (whole series) and `Instance::update` (new bars, or the forming bar again with a new tick). `PineStudy::run` runs a closed series at once. Bars are `Bar { time (open, epoch ms), open, high, low, close, volume }`; daily bars may be stamped at the session open (Joseph) or at 00:00 UTC (OpenTern). |
| `syminfo.*` | `Env`'s symbol fields (`SymbolInfo`: tickerid, description, mintick, currency, basecurrency, kind, min_qty, pointvalue, timezone, country, sector, industry). Other symbols' details come from `Host::symbol`. |
| Exchange calendar | `Env::calendar`, a `SessionCalendar` (`session(day)`, `local_date(ts)`, `extended_phase(ts)`). With the default `market-core` feature, `ExchangeCalendarAdapter` wraps `joseph-market-core`'s XNYS, XTAI, XNSE and USBOND calendars; `None` trades around the clock. Other symbols' calendars come from `Host::calendar`. |
| `request.security`, `request.security_lower_tf` | `Host::bars(symbol, timeframe)`, called synchronously while the script runs. `Script::requests()` lists the requests whose symbol and timeframe are constants, for prefetching; `Instance::wanted()` lists the series the host could not serve, for a second pass. The chart's own symbol at the same or a higher timeframe is built from the chart's bars. |
| Libraries | `Host::library(&LibraryPath)` by `publisher/name/version`. The bundled TradingView libraries resolve first. |
| Limits | `Env::limits` (`Limits`): loop iterations per bar (5,000,000), a per-bar time budget (500 ms, as TradingView; `None` on targets without a clock), log and alert caps, and the default `max_bars_back` (5,000). |

`NoHost` serves nothing; `MemoryHost` keeps libraries, feeds and symbols in
memory for tests, tools and single-process use.

### Outputs

All output types are Joseph-owned and derive serde; a later wave maps them
onto the contracts.

- `Meta` (shared through `Arc`, freed with the script): placement, format,
  inputs (`InputSpec` with kind, limits, options, group, inline, tooltip,
  display, confirm, whether an `active=` rule exists), plots (`PlotSpec` with
  all 17 styles, palette, width, offset, display mask, `force_overlay`,
  `trackprice`, `join`, `show_last`, format and precision, line style, shape,
  arrow sizes, character), hlines and fills (including gradients). Input-driven
  rules are evaluated on the server through `InputSpec::is_active`,
  `PlotSpec::resolved` and `FillSpec::visible_with`.
- `Output`: per-bar columns of plot values, palette indexes, raw script
  colours, auxiliary colours (text, wick, border) and fill colours. Status
  line and Data Window values are these columns read at a bar, filtered by
  each plot's display mask.
- `Drawings`: labels, lines, boxes, tables, linefills and polylines with every
  Pine field, each with its stable heap `id`.
- `Alert` (from `alert()` and `alertcondition`, with title, frequency and
  whether it fired on a forming bar), `LogEntry` (level, bar, time, line,
  message), and `Error` (line, column, message) for compile and runtime
  errors.

## `ta` primitives

Where `joseph-indicators` already has a primitive with Pine's exact
semantics, the engine uses it, so a Pine script and Joseph's built-in
indicator agree bar for bar: `Sma`, `Smooth` (`ta.ema`, `ta.rma`), `Wma`,
`Stdev`, `Dev` (`MeanDeviation`), `Extreme` (`highest`, `lowest` and their
`…bars`), `Rsi`, `Linreg`, `Stoch`, `Atr`, `Prev`, `Sum` and `Change`. The rest
is ported from OpenTern `series/src/ta.rs` and built on those: `Hist`, `Vwma`,
`Hma`, `Alma`, `Roc`, `Tr` (with `handle_na`), `Cci`, `Cum`, `FixNan`, `Mfi`,
`Dmi`, `Sar`, `Supertrend`, `Vwap` and `Cross`. `joseph-indicators` is
unchanged.

## OpenTern deviations fixed

| OpenTern behaviour | joseph-pine |
|---|---|
| Every compile leaked its `Meta` (`Box::leak`) | Owned declaration shared through `Arc`, freed with the script |
| `barstate.isnew` always true | True only on a bar's first run |
| `varip` arrays, maps and objects reset on every tick | Copied across ticks (`Heap::import`), `varip` fields too |
| `max_bars_back` ignored; reads past the buffer gave `na` | TradingView's "historical buffer's limit" runtime error; the declaration's `max_bars_back` and `max_bars_back(var, num)` size the buffers |
| Enum members were their title strings | `V::Enum` values, equal only to the same member of the same enum; usable as map keys |
| Libraries found by title only; `export` dropped; library methods global | Resolved by `publisher/name/version`; non-exported functions, methods, types and enums stay private; library methods are callable on values or through the alias, not as the importer's plain functions |
| `na` where v6 promises `false` | Missing history of a bool series, a bool `if`/`switch` with no branch taken, new bool arrays and bool fields are `false` in v6 |
| Diagnostics with a line only | Every syntax node keeps line and column; lexer, parser, compile and runtime errors report both |
| Loop limit by count only | Iteration cap plus a per-bar time budget, both host-configurable |
| `not` parsed below the comparisons | Unary `not` binds as tightly as unary minus |
| Drawings dropped `force_overlay`, fonts, bold/italic and wrapping | Kept on every object, and their setters work |
| Named time zones needed the host's tz database | The tz database is bundled (`jiff` `tzdb-bundle-always`) |
| `syminfo.pointvalue` fixed at 1; country, sector and industry empty | Read from the host's `SymbolInfo` |
| `lookahead_on` on the chart's own symbol saw the partial longer bar on history | Sees the whole longer bar, as for a series the host supplies |
| `ta.*` lengths unbounded and reserved up front (a huge length aborted the process) | Lengths are capped at 1,000,000 bars and windows grow with their values |

## Coverage against the v6 reference

[`02-builtins-coverage.md`](../../docs/migration/opentern-study/02-builtins-coverage.md)
lists the 901 built-ins of TradingView's v6 reference (functions, variables,
constants, types) with OpenTern's status. joseph-pine starts from that and
changes it as follows:

| | Implemented | Partial | Missing | Total |
|---|---|---|---|---|
| OpenTern (study) | 683 | 181 | 37 | 901 |
| joseph-pine, wave 1 | 633 | 149 | 119 | 901 |

- **Now implemented** (31 items that were partial): `barstate.isnew`;
  `syminfo.pointvalue`, `syminfo.country`, `syminfo.sector`,
  `syminfo.industry` (from the host's `SymbolInfo`);
  `font.family_default`, `font.family_monospace`; `text.format_bold`,
  `text.format_italic`, `text.format_none`, `text.wrap_auto`,
  `text.wrap_none`; `label.new`, `label.set_text_font_family`,
  `label.set_text_formatting`; `box.new`, `box.set_text_font_family`,
  `box.set_text_formatting`, `box.set_text_wrap`; `table.new`, `table.cell`,
  `table.cell_set_text_font_family`, `table.cell_set_text_formatting`;
  `polyline.new`.
- **Moved to the strategy seam** (82 items): the 47 `strategy.*` functions and
  35 `strategy.*` variables compile and bind their arguments but stop the
  script with a runtime error until the broker is wired in. The 14
  `strategy.*` constants and the `strategy()` declaration work.
- **Unchanged**: every other namespace keeps the study's status: `ta` (69),
  `math` (28), `map` (11), `color` (25), `input` (14), `log` (3) and the plot
  outputs (27) are complete; `array`, `matrix`, `str`, `syminfo`,
  `timeframe`, `session`, `chart`, `ticker`, time functions, `alert`,
  `currency` and the corporate-data constants keep their partial items; and
  the 37 built-ins OpenTern lacks are still missing (`request.financial`,
  `request.economic`, `request.dividends`, `request.splits`,
  `request.earnings`, `request.quandl`, `request.seed`, `request.footprint`,
  `ticker.renko/linebreak/kagi/pointfigure`, `runtime.calculation.mode*`,
  `footprint.*`, `volume_row.*`, `aggressor*`).
- **Language**: 46 implemented, 8 partial, 2 missing of 56 (the `once`
  keyword and the `@strategy_alert_message` annotation), as in the study;
  enums, libraries and the v6 bool rule now follow the manual.

## Left for later waves

- **Strategies (wave 2):** wire `joseph-backtest`'s broker emulator (see its
  README, "Wiring the consumers"). `Script::strategy_props()` already holds
  the `strategy(...)` arguments for `Props::from_json(args, mintick,
  mincontract)` (`Env::mintick`, `Env::mincontract()`), and `with_props`
  applies a Properties dialog's overrides. `natives/strategy.rs` lists every
  `strategy.*` signature; each function maps onto one `Command` for
  `Broker::apply` and each variable onto a `Broker` reader. `PineStudy::bar`
  marks where `open_bar`/`close_bar`, or the fill-group loop for
  `calc_on_order_fills` (with the kept `Frame::snapshot`, `take_hist`,
  `retain_varip` and `Heap::rollback`), and `resume_fill_bar` on live bars
  belong. The Pine-state oracle tests (`conditional_state.pine` and the two
  order-fill rollback cases) land with it.
- **Type and qualifier checker (wave 2):** a pass over the spanned AST for
  Pine's types and the const/input/simple/series lattice, the v6 compile
  errors (implicit int-to-bool, `na()` on bools, `[]` on literals and fields,
  redeclarations), warnings, and annotations (`//@function`, `//@param`, …).
- **Missing built-ins (wave 2):** the `request.*` data functions, `ticker`
  chart types, `runtime.calculation.mode`, footprints, `once`, and the
  partial items above (`chart.*`, `syminfo` fundamentals, currency
  conversion, `sort_field`, `timeframe_bars_back`).
- **Bindings and contracts:** the PyO3 binding, a compile API with
  `language: pine` in both Market services, the output contracts and the
  Terminal painter, alert delivery honouring `alert()` frequencies, library
  storage by owner, name and version.

## Tests

```sh
cargo +1.94.1 test -p joseph-pine
```

- Unit tests next to the code, `src/tests.rs` (core semantics) and
  `src/hunt.rs` (regressions found against the manual), ported from OpenTern
  with the deviations above asserted the Joseph way.
- `tests/`: Joseph's own conformance fixtures per language feature and
  namespace (`conformance.rs`), `ta` parity with `joseph-indicators` bar for
  bar within 1e-9 (`ta_parity.rs`; `ta.supertrend` gives 0 on the first bar
  as Pine's reference code does, where the built-in gives `na`), realtime and
  input semantics (`realtime.rs`), a deterministic mutation fuzzer
  (`fuzz.rs`; `JOSEPH_PINE_FUZZ_ROUNDS`, `JOSEPH_PINE_FUZZ_SEED` and
  `JOSEPH_PINE_FUZZ_TRACE` set the rounds, the seed and a file that records
  each mutant) and a 10,000-bar compile-and-run check (`perf.rs`; about
  1 ms to compile and 0.3 s to run in release).

## Licence

MIT, except `src/libs.rs` and `libs/TradingView/*.pine`, which are MPL-2.0
file by file; the crate declares `MIT AND MPL-2.0`. See the repository
`NOTICE`.
