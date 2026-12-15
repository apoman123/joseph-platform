# joseph-pine

A native Pine Script® v5/v6 engine in Rust: lexer, parser, compiler and a
bar-by-bar interpreter with every built-in namespace, strategies included:
`strategy.*` drives [`joseph-backtest`](../backtest/README.md)'s broker
emulator and returns its Strategy Report. It is a library with no I/O. The Rust Market service links it directly; a later wave
exposes it to the Python Market service through a PyO3 binding.

The engine is ported from OpenTern's `crates/pine` (MIT, commit
`3b1e4d7c026f587837fbf769f6d52d188d778bd6`) together with the parts of its
`series` and `core` crates it needs. It is the wave 1 delivery of
[the Pine and OpenTern parity plan](../../docs/migration/PINE_AND_OPENTERN_PARITY.md);
the specification is in [`docs/migration/opentern-study/`](../../docs/migration/opentern-study/).
Strategies on the shared broker are the wave 2 delivery.

Pine Script® and TradingView® are trademarks of TradingView, Inc. This is an
independent implementation written from the public reference manual.

## Architecture

```
source ─► lexer::lines ─► parser::Parser ─► check ─► compile ─────────────► Script
          tokens with      ast::Stmt/Expr    types and  slots, constants,     { Program, Arc<Meta>,
          line:column      with spans        qualifiers per-call-site state,    warnings }
                                             (errors,   declarations → Meta         │
                                             warnings)                              ▼
                                                    Instance / PineStudy::step per bar (run)
```

| Module | Role |
|---|---|
| `lexer` | Logical lines of tokens; each token keeps its line and column. Joins wrapped lines (open brackets, trailing operators, indents that aren't a multiple of four, v6 wrapped strings) and reads `"""` and `'''` multiline strings. |
| `parser`, `ast` | Recursive descent into `Stmt`/`Expr` nodes, each with the `Span` of its first token and an `export` flag; declarations and parameters keep their `const`/`simple`/`series` qualifier. Nesting is capped at 512 levels, so hostile input is an error, not a stack overflow. |
| `check` | The static type and qualifier checker (see below), with TradingView's v6 built-in signatures in `check/v6.sigs`. |
| `docs` | `//@description`, `//@function`, `//@param`, `//@returns`, `//@type`, `//@field`, `//@enum` and `//@variable` annotations, attached to their declarations for editor hovers (`docs()`). |
| `compile` | Resolves names to frame slots, folds constants, gives each stateful built-in call and each user-function call site its own state, compiles libraries, `request.*` bodies (with `slice`) and the declarations into the study `Meta`. |
| `run` | The tree-walking interpreter (`X::eval`, `X::stmt`), frames with per-slot history rings, `G` (the running state), `PineStudy`. |
| `instance` | `Instance`: Pine's execution model over history, the forming bar and its ticks (commit, rollback, `varip` carry). |
| `heap` | Arrays, maps, matrices, user types and drawings behind handles, with mark-and-sweep collection between bars and per-kind drawing limits. |
| `natives` | Built-ins: `mod.rs` (module root: declares and re-exports the files below), `core.rs` (the `na`/`nz`, `math.*`, `str.*`, `color.*`, `input`, `barstate`, time, session and log/alert built-in table), `ta.rs`, `collections.rs` (`array`, `map`, `matrix`), `draw.rs` (drawings and `chart.point`), `chart.rs` (chart-context argument helpers), `time.rs` (time, session, timeframe and date helpers), `text.rs` (text, number, colour and formatting helpers), `syminfo.rs` (symbol, currency and ticker facts), `log_alert.rs` (logging and alert firing), `security.rs` (`request.security*`, currency conversion), `chart_bars.rs` (Renko, Line Break, Kagi and Point & Figure bars), `strategy.rs` (`strategy.*` on the broker, order-fill alerts, the bar magnifier and currency rates). |
| `strategy` | `StrategyReport`: the Strategy Report, fills and waiting orders a strategy run returns. |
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

### Strategies

A `strategy()` script owns a `joseph-backtest` `Broker`, built from its
declaration with `Props::from_json(args, syminfo.mintick,
syminfo.mincontract)`. Each `strategy.*` function is one `Command` for
`Broker::apply`; each variable and trade accessor reads the broker.
`PineStudy::bar` drives it as the backtest README's low-level loop says:

- **By default** the broker fills at the open and along the bar's path
  (`open_bar`), the script runs on the close, and `close_bar` fills
  `process_orders_on_close` orders and records equity. On a forming bar the
  script doesn't run (TradingView's "on bar close"), but orders still fill.
- **`calc_on_order_fills`** walks the bar in fill groups
  (`begin_fill_bar`, `next_bar_fill_group`). After each group the script
  runs again from the state the bar began with: `var` slots, histories and
  the heap roll back (`Frame::snapshot`, `take_hist`, `retain_varip`,
  `Heap::rollback`), while `varip` slots and fields, the broker, logs and
  alerts are kept. The closing calculation follows, then the fills at the
  close, which the script sees on the next bar.
- **A forming bar** with `calc_on_every_tick` or `calc_on_order_fills`
  resumes the broker from its previous update (`resume_fill_bar`), so
  orders fill once and only on what is new; the alert bookkeeping is carried
  with it.
- **`calc_on_every_history_tick`** runs each historical bar on its open,
  its nearer extreme and its other extreme (each on a copy, as a forming
  bar's ticks are) before its close, resuming the broker between them;
  `barstate.isconfirmed` is false on those ticks.
- **`use_bar_magnifier`** fills along the host's lower-timeframe bars of
  the chart symbol (`magnifier_request` below); without them the broker
  falls back to the four-point path and `Instance::wanted` lists the feed.
- **Currency.** With `strategy(currency = …)` different from the symbol's,
  each bar's rate comes from `Host::currency_rate`; profits, commission,
  margin, sizing and `strategy.convert_to_account`/`convert_to_symbol` use
  it. A missing rate stops the script with an error that names the pair.
- **Order-fill alerts.** Each fill raises one `Alert` of kind
  `AlertKind::OrderFill` (a reversal's two legs are one order). The message
  is the `//@strategy_alert_message` annotation, or TradingView's default
  "Order {{strategy.order.action}} @ {{strategy.order.contracts}} filled on
  {{ticker}}. New strategy position is {{strategy.position_size}}", with
  `{{strategy.order.action}}`, `.contracts`, `.price`, `.id`, `.comment`,
  `.alert_message`, `{{strategy.position_size}}`,
  `{{strategy.market_position}}`, `{{strategy.market_position_size}}`,
  `{{strategy.prev_market_position}}`,
  `{{strategy.prev_market_position_size}}` and the study placeholders
  (`{{close}}`, `{{ticker}}`, `{{plot_0}}`, …) filled in.
  `{{strategy.order.alert_message}}` is the order's `alert_message`, an
  exit leg's `alert_profit`, `alert_loss` or `alert_trailing`, or for a
  risk rule's forced close the rule's `alert_message`; `disable_alert`
  silences an order. On a forming bar a fill alerts once across its ticks
  and the bar's close.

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
| `syminfo.*` | `Env`'s symbol fields (`SymbolInfo`: tickerid, description, mintick, currency, basecurrency, kind, min_qty, pointvalue, timezone, country, sector, industry, and the flattened `SymbolDetails`: session, volumetype, root, isin, current_contract, expiration_date, employees, shareholders, shares outstanding, recommendations and target prices). Every field has a serde default; missing numbers read as `na`. `syminfo.root` is derived from futures tickers (`ES1!`, `ESZ2025` → `ES`) when the host leaves it empty. Other symbols' details come from `Host::symbol`. |
| `chart.*` | `Env::with_chart(ChartInfo)`: background and foreground colours, `ChartType` (standard, heikinashi, renko, kagi, linebreak, pnf, range) and the visible range as optional bar open times; by default a dark standard chart whose visible range is the first to the last bar. |
| `runtime.calculation.mode` | `Env::with_calculation_mode(CalculationMode::Chart \| Alert)`, chart by default. |
| Ticker ids with modifiers | `ticker.new`, `ticker.modify` and `ticker.inherit` write `TickerId`s: a plain symbol, or `=` and JSON with `session`, `adjustment`, `backadjustment`, `settlement_as_close`, `currency` and a non-standard `chart`. `Host::bars` receives `TickerId::data_symbol()` (the symbol with its session and adjustment modifiers; the engine builds chart types and converts currencies itself) and reads it back with `TickerId::parse`; a host that has no modified series gets asked for the plain symbol. |
| Exchange calendar | `Env::calendar`, a `SessionCalendar` (`session(day)`, `local_date(ts)`, `extended_phase(ts)`). With the default `market-core` feature, `ExchangeCalendarAdapter` wraps `joseph-market-core`'s XNYS, XTAI, XNSE and USBOND calendars; `None` trades around the clock. Other symbols' calendars come from `Host::calendar`. |
| `request.security`, `request.security_lower_tf` | `Host::bars(symbol, timeframe)`, called synchronously while the script runs. `Script::requests()` lists the requests whose symbol and timeframe are constants, for prefetching; `Instance::wanted()` lists the series the host could not serve, for a second pass. The chart's own symbol at the same or a higher timeframe is built from the chart's bars. Heikin Ashi, Renko, Line Break, Kagi and Point & Figure bars are built from the standard ones (`natives/chart_bars.rs` documents the algorithms and their differences from TradingView). With `currency =`, open, high, low and close are converted at `Host::currency_rate` per bar (volume is not). |
| Libraries | `Host::library(&LibraryPath)` by `publisher/name/version`. The bundled TradingView libraries resolve first. |
| Limits | `Env::limits` (`Limits`): loop iterations per bar (5,000,000), a per-bar time budget (500 ms, as TradingView; `None` on targets without a clock), log and alert caps, and the default `max_bars_back` (5,000). |
| Currency rates | `Host::currency_rate(from, to, time)`: units of `to` per unit of `from` for the bar that opens at `time`, as TradingView takes it (the previous daily close of the pair). Strategies whose `currency` differs from `syminfo.currency` need it on every bar; `request.currency_rate` and `request.security*(currency = …)` read it too (the engine asks for the inverse pair when one is missing). `MemoryHost::set_currency_rates` keeps step series and `set_currency_rate` one fixed rate. |
| Declaration | `Meta::declaration` (`Declaration`): `scale`, `explicit_plot_zorder`, `behind_chart`, `calc_bars_count`, `max_bars_back` and `dynamic_requests`. |
| Alerts | `alert()` frequencies apply on realtime bars: `alert.freq_all` on every run, `alert.freq_once_per_bar` on the first run that calls it (remembered across the bar's ticks), `alert.freq_once_per_bar_close` on the closing run. Historical bars report every call; a host delivers the realtime ones. |
| Bar-magnifier bars | `Host::bars(tickerid, lower)`, the same `request` feed `request.security_lower_tf` reads, at the lower timeframe `Script::magnifier_request(chart_tf)` names (10 minutes for 1h, 30 for 4h, 60 for 1D, 1D for 1W, …). Prefetch it for strategies with `use_bar_magnifier`. |
| Strategy properties | `Script::strategy_props()` holds the `strategy(...)` arguments (presentation ones such as `scale`, `explicit_plot_zorder`, `behind_chart` and `calc_bars_count` included, for the host); `Script::with_props` applies a Properties dialog's overrides. |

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
- `Alert` (from `alert()`, `alertcondition` and strategy order fills, told
  apart by `AlertKind`, with title, frequency and whether it fired on a
  forming bar), `LogEntry` (level, bar, time, line, message), and `Error`
  (line, column, message) for compile and runtime errors.
- `strategy::StrategyReport` (`PineStudy::report(bars, tf)`,
  `Instance::report(bars, tf)`): `joseph-backtest`'s `Report` with all six
  tabs (Overview with the equity series, Performance, Trades analysis,
  Risk/performance ratios, the List of trades and Properties with the
  symbol, timeframe and inputs), the fills and the waiting orders.
  `PineStudy::broker`/`Instance::broker` expose the broker itself;
  `joseph_pine::backtest` re-exports the crate.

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

## Type and qualifier checker

`check` runs on the syntax tree before the compiler, for v5 and v6 scripts
(v4 and older are not checked). It gives every expression a qualified type:
a type (`int`, `float`, `bool`, `color`, `string`, an enum, a unique
parameter type such as `plot_style` or `plot_display`, a drawing,
`chart.point`, `plot`/`hline`, `array<T>`, `matrix<T>`, `map<K, V>`, a
user-defined type, a tuple or `void`) and a qualifier in the lattice
`const < input < simple < series`. `compile()` fails with the first error
(the compiler's name and shape errors win on the same line);
`Script::warnings()` keeps the warnings and `diagnose(src, env)` lists
every error and warning for an editor.

The rules, from the manual's Type system, Operators, Variable declarations,
User-defined functions, Methods, Enums, Objects and v6 migration pages:

- **Built-in calls** resolve against TradingView's v6 reference: every
  overload with the qualified types each parameter accepts and what it
  returns (`check/v6.sigs`, written by `tools/pine_reference_signatures.py`
  from the reference page's data; names and types only). Arguments bind by
  position and name; among the overloads that fit, the one needing the
  fewest int-to-float widenings, then the narrowest parameter types, then
  the weakest return qualifier wins (so `int(LEN)` of a constant is
  `const int` and `ta.valuewhen(c, time, 0)` is `int`). Generic parameters
  and returns (`array.get` → the element type, `map.get` → the value type,
  `request.security` → the expression's type, `input.enum` → the enum)
  follow the collection or expression they work on.
- **Qualifiers**: an expression takes its strongest operand's qualifier;
  `[]` and reference types are `series`; inputs are `input` except
  `input.source`; a variable declared with a qualifier keyword keeps it and
  rejects stronger values, and one declared `const` can't be reassigned; in
  v6 a variable some `:=` changes is `series` (v5 kept its first value's
  qualifier, as TradingView did). Tuples returned from local scopes share
  one qualifier, at least `simple`.
- **Casts**: `int` widens to `float` everywhere (and an `int` array element
  to a `float` one); nothing else converts implicitly. In v6 numbers are not
  `bool`s, `bool` is never `na` (`bool b = na`, `na()`, `nz()` and
  `fixnan()` on bools are errors) and unique parameters don't take `na`; v5
  keeps its looser rules for all four.
- **Declarations**: an untyped `x = na` needs a type keyword; `void` can't
  be assigned; tuple declarations need a tuple of the same size; a name
  can't be declared twice in one local scope, and a built-in variable the
  script already read can't be redeclared.
- **Operators**: arithmetic on numbers (`+` also on two strings, `+`/`-` on
  display masks and text formats), `<`/`>` on numbers only, `==`/`!=` on the
  same type (an enum only with its own members; in v6 never against a
  literal `na`), `and`/`or`/`not`, `?:` and `if`/`switch` conditions on
  `bool` (CE10101), branches of one type, no tuples from `?:`; v6 forbids
  `[]` on a literal or directly on a user-defined type's field.
- **User functions** are checked once per distinct set of argument types,
  as Pine compiles them: a typed parameter checks its argument, an untyped
  one takes the argument's type and qualifier; overloads pick the first
  definition whose typed parameters fit; a function whose parameters are all
  typed is also checked where it is written. Bodies see only the globals
  declared before them; recursion is the compiler's error. A function that
  ends with `once` returns nothing.
- **Methods** resolve on the receiver: user methods by their first
  parameter's type first, then the built-in method families of the
  reference (`array`, `matrix`, `map`, `str`, drawings, `chart.point`).
- **User-defined types and enums**: `T.new()` arguments match the fields'
  types; field reads and assignments use the field's type; enum members are
  `const` values of their own enum.

Warnings:

| Code | When |
|---|---|
| CW10003 | A history-dependent call (`ta.*`, `fixnan`, `timeframe.change`, or a user function using `[]` or one of them) runs in an `if`/`switch` block, a `?:` branch, a lazy `and`/`or` operand in v6, a later `if`/`switch` condition or a loop. `math.random` and `request.*` are not flagged. |
| CW10026 | More than one input on the same `inline` row and `group` has a title. |
| — | A local variable shadows an outer one (`Shadowing variable "x" which exists in parent scope…`) or a built-in variable. |

Known differences from TradingView:

- Library members (`lib.f()`, `lib.Type`) and v4 names are typed `any` and
  accepted; an imported library is compiled, not type-checked again.
- Collections accept an `int` element where a `float` one is expected, and
  `int / int` is typed `int`, so a few scripts TradingView rejects pass.
- `x = plotcandle(…)` and the other output calls that return `void` may be
  assigned (published scripts do it); other `void` values may not.
- `nz()`'s `replacement` is optional although the reference data marks it
  required; a `fill()` of two `hline`s takes the gradient arguments the
  plot form has (the manual's FAQ uses them).
- `timestamp()` of constants is `const int` (the reference says `simple`),
  as `input.time(timestamp(2024, 1, 2))` needs.
- The manual's own examples disagree with its rules twice: the Methods
  page calls `na()` on a `bool` (the v6 migration guide forbids it) and a
  FAQ answer plots a `bool` (the reference's `plot()` takes numbers only).
  The checker follows the rules.
- Messages follow TradingView's wording where the manual quotes it; the
  rest are written in the same style and may differ word for word.

The checker was measured on the 881 v5 and v6 example scripts of the User
Manual: 74 fail, and each is an example the manual shows failing on
purpose, one that imports a library the engine doesn't have, one that uses
a `request.*` data function or footprint the engine doesn't serve yet, a
fragment that isn't a whole script, or one of the two disagreements above.
The two bundled TradingView libraries and OpenTern's 98 corpus, oracle and
demo scripts all pass. `tests/checker.rs` `survey_a_folder` repeats such a
survey on any folder.

## Coverage against the v6 reference

[`02-builtins-coverage.md`](../../docs/migration/opentern-study/02-builtins-coverage.md)
lists the 901 built-ins of TradingView's v6 reference (functions, variables,
constants, types) with OpenTern's status. joseph-pine starts from that and
changes it as follows:

| | Implemented | Partial | Missing | Total |
|---|---|---|---|---|
| OpenTern (study) | 683 | 181 | 37 | 901 |
| joseph-pine, wave 1 | 633 | 149 | 119 | 901 |
| joseph-pine, wave 2 (strategies) | 773 | 91 | 37 | 901 |
| joseph-pine, wave 2 (built-ins, checker) | 851 | 20 | 30 | 901 |

The `strategy` namespace by kind:

| `strategy` namespace | Implemented | Partial | Missing | Total |
|---|---|---|---|---|
| OpenTern (study) | 88 | 8 | 0 | 96 |
| joseph-pine, wave 1 | 14 | 0 | 82 | 96 |
| joseph-pine, wave 2: functions | 47 | 0 | 0 | 47 |
| joseph-pine, wave 2: variables | 35 | 0 | 0 | 35 |
| joseph-pine, wave 2: constants | 14 | 0 | 0 | 14 |
| joseph-pine, wave 2 | 96 | 0 | 0 | 96 |

Wave 2's built-ins and the type checker change the strategies row as
follows:

- **Types** (3, partial → implemented): `const`, `simple` and `series` are
  checked as qualifiers (see the checker above).
- **Language** (56 of 56 implemented): the `once` keyword and the eight
  documentation annotations (`@description`, `@enum`, `@function`,
  `@param`, `@returns`, `@variable`, `@type`, `@field`, kept by `docs.rs`
  for hovers and library documentation) complete it.

- **Missing → implemented** (7): `ticker.renko`, `ticker.linebreak`,
  `ticker.kagi`, `ticker.pointfigure` (bars built in the engine);
  `runtime.calculation.mode`, `runtime.calculation.mode.chart`,
  `runtime.calculation.mode.alert`.
- **Partial → implemented** (68): `str.match` (Java-style look-around and
  back-references through `fancy-regex`); `array.sort`,
  `array.sort_indices`, `array.binary_search`,
  `array.binary_search_leftmost`, `array.binary_search_rightmost`,
  `matrix.sort` (`sort_field`); 23 `syminfo.*` variables
  (`current_contract`, `employees`, `expiration_date`, `isin`, the seven
  `recommendations_*`, `root`, `session`, `shareholders`,
  `shares_outstanding_float`, `shares_outstanding_total`, the six
  `target_price_*`, `volumetype`); `session.isfirstbar_regular`,
  `session.islastbar_regular`, `session.regular`, `session.extended`; the
  11 `chart.*` variables; `ticker.new`, `ticker.modify`, `ticker.inherit`;
  `time`, `time_close` (`timeframe_bars_back`, negative `bars_back`, the
  form without a time zone); `alert` and the three `alert.freq_*`
  constants; `indicator` (every parameter is kept); `display.pine_screener`
  (a mask bit); `scale.left`, `scale.right`, `scale.none`; the three
  `adjustment.*`, three `backadjustment.*` and three
  `settlement_as_close.*` constants (carried in ticker ids).
- **Still partial**: `request.security` and `request.security_lower_tf`
  (`ignore_invalid_symbol`, `ignore_invalid_timeframe` and
  `calc_bars_count` are accepted but an unknown symbol simply stays `na`);
  `timeframe.isticks` (always false: `Timeframe` has no tick unit and
  Joseph has no tick charts); `bid`, `ask` and the `dividends.future_*`
  and `earnings.future_*` variables (they need data Joseph doesn't serve).
- **`ta.pivothigh`/`ta.pivotlow` ties**: TradingView's reference and
  manual don't state the tie rule; the engine keeps OpenTern's (strict on
  the left, ties allowed on the right, so the first of two equal highs is
  the pivot), and `tests/builtins_wave2.rs` pins it.

Wave 2's strategies changed wave 1's counts as follows:

- **Strategies** (82 items, missing → implemented): the 47 `strategy.*`
  functions (`entry`, `order`, `exit`, `close`, `close_all`, `cancel`,
  `cancel_all`, the six `strategy.risk.*` rules, the 18
  `strategy.closedtrades.*` and 13 `strategy.opentrades.*` accessors,
  `convert_to_account`, `convert_to_symbol`, `default_entry_qty`) and the 35
  variables run on the broker. OpenTern's 8 partial items are complete:
  `alert_message` and `disable_alert` raise order-fill alerts, the
  conversions use the host's rate, and `strategy.account_currency` is the
  declaration's `currency`.
- **`strategy()`** (partial → implemented): every parameter is read.
  `calc_on_every_history_tick` (new), `use_bar_magnifier`, `currency`,
  `risk_free_rate` (Sharpe and Sortino), `margin_long`/`margin_short`,
  `close_entries_rule`, `backtest_fill_limits_assumption`,
  `process_orders_on_close`, `calc_on_every_tick`, `calc_on_order_fills`
  and the sizing and cost parameters drive the broker; `max_bars_back`
  sizes the buffers; `dynamic_requests` is how requests always work;
  `fill_orders_on_standard_ohlc` needs nothing, since the engine fills on
  the chart's own OHLC and runs no Heikin Ashi charts; the presentation
  parameters reach the host through `strategy_props()`.
- **`request.currency_rate`** (partial → implemented) and the 56
  **`currency.*` constants** (partial → implemented): rates come from
  `Host::currency_rate`.
- **Language**: the `//@strategy_alert_message` annotation is implemented
  (47 implemented, 8 partial, 1 missing of 56; `once` is still missing).

Wave 1 changed the study's counts as follows:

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

- **Strategy state, still open:** TradingView keeps a `var` array apart
  from a `varip` variable that aliases it (`sameSize=0` in the
  `conditional_state` oracle); the engine shares one array, as OpenTern
  does. TradingView's rule for skipping the separate closing calculation
  after a fill on the last path point is not known yet (see the backtest
  oracles' README). Neither changes a trade.
- **Missing built-ins:** the `request.*` data functions
  (`request.financial`, `request.economic`, `request.dividends`,
  `request.splits`, `request.earnings`, `request.quandl`, `request.seed`,
  `request.footprint`), footprints (`footprint.*`, `volume_row.*`,
  `aggressor*`), and the partial items above.
- **Terminal:** the painter for the Pine output keys and a Pine editor mode.
  Both Market services now run Pine through `crates/pine-host` (the Python
  one through the `crates/pine-py` binding), with typed output contracts,
  `alert()` frequencies on alert events and tenant library resolution; see
  [Pine scripts](../../docs/scripting/PINE_SCRIPTS.md).

## Tests

```sh
cargo +1.94.1 test -p joseph-pine
```

- `tests/builtins_wave2.rs`: `chart.*`, `runtime.calculation.mode`,
  currency rates and conversion, `sort_field`, `time()` offsets, the
  `syminfo` details, regular-session bars, ticker ids with modifiers,
  non-standard chart bars, the declaration and `display.pine_screener`,
  `alert()` frequencies on ticks, Java-style `str.match` and the pivot tie
  rule.
- `tests/checker.rs`: valid v6 and v5 scripts covering every language
  feature, invalid scripts asserting each error's line, column and
  message, the warnings, and an ignored survey of a folder of scripts
  (`JOSEPH_PINE_CHECK_DIR`).
- Unit tests next to the code, `src/tests.rs` (core semantics) and
  `src/hunt.rs` (regressions found against the manual), ported from OpenTern
  with the deviations above asserted the Joseph way.
- `tests/`: Joseph's own conformance fixtures per language feature and
  namespace (`conformance.rs`); strategies end to end (`strategy.rs`: one
  generic script per order type and rule with hand-worked fills and report
  numbers, alerts, currency, the bar magnifier, history ticks and every
  variable); OpenTern's Pine-level `calc_on_order_fills` tests with the two
  rollback cases (`order_fills.rs`), the TradingView order-fill oracles run
  as Pine, `conditional_state.pine` included (`oracles.rs`, reading
  `crates/backtest/tests/oracles/order_fills/`), and live-bar order
  carry-over (`live_bars.rs`); `ta` parity with `joseph-indicators` bar for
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
