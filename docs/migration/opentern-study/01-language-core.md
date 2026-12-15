# OpenTern Pine engine: language core study

> **Note (2026-12-15).** Citations in this study reflect the tree as of the study date.
> A later structural refactor moved `adapters/twse.py`, `adapters/alpaca.py` and
> `adapters/sinopac.py` into packages and split `scripts/service.py`, `oms/service.py`,
> `pine/src/natives/mod.rs` and `lwc-chart-port.ts` into modules. Paths that no longer
> exist have package/module replacements; line numbers are historical.

Source: `ahaan-shah/opentern` at `3b1e4d7c026f587837fbf769f6d52d188d778bd6` (v0.3.17+4),
read in `the OpenTern checkout`. Paths below are relative to
`crates/pine/` unless they start with `crates/` or `docs/`. Line numbers are at
that commit. The code was only read; none of it was built or run.

Reference docs: the TradingView Pine v6 User Manual, Language section. Pages
that were fetched: execution-model (time-series content redirects there),
script-structure, identifiers, operators, variable-declarations,
conditional-structures, loops, type-system, user-defined-functions, objects,
enums, methods, arrays, matrices, maps, built-ins, concepts/libraries,
writing/limitations and migration-guides/to-pine-version-6. Three URLs
returned 404 and were not available: `/language/tuples/`,
`/language/user-defined-types/` and `/language/libraries/`. Tuple and UDT
rules came from the other pages. Some of the longer pages were summarized
rather than read in full. Doc claims marked "(unverified)" below need a
check against the live page.

---

## 0. Key findings

| # | Finding | Where |
|---|---|---|
| 1 | The engine is a **tree-walking interpreter over two Rust enums**: `E` for expressions and `S` for statements. Names are resolved to `u16` frame slots at compile time. `docs/design.md` §6 describes a `logos` lexer, a qualifier/type checker and "register bytecode", but none of these exist. The lexer is hand-written and the only typing is the best-effort inference in `Cx::infer`. | `compile.rs:103`, `compile.rs:250`, `compile.rs:2003`; `docs/design.md:202` |
| 2 | Values are **dynamically typed** (`enum V`). The engine assumes scripts are already well typed because they compiled on TradingView. Most v6 compile errors, such as implicit int-to-bool or `[]` on a literal or field, are accepted. | `value.rs:1-22` |
| 3 | Rollback of the forming bar is done by **cloning the whole study**. The committed state is cloned, the tick is run on the clone, and the clone is thrown away. `varip` values are copied from the previous tick's clone. The heap uses `Arc<Obj>` copy-on-write, so the clone is cheap. | `run.rs:117`; `crates/series/src/study.rs:1302-1384` |
| 4 | **`varip` objects** (arrays, maps, UDTs held by a `varip` slot) do **not** survive realtime ticks. Only scalar `varip` values are carried over (`run.rs:120`). They do survive `calc_on_order_fills` recalculations, which use a separate heap rollback. | `run.rs:117-137`, `heap.rs:356` |
| 5 | **History** uses a ring buffer per slot. It is sized to the largest constant `[n]` seen; a non-constant offset gets 5000 entries (`DYN_HIST`). `max_bars_back` is a no-op. Reading past the buffer returns `na`; there is no RE10143-style error and no restart. | `compile.rs:23`, `compile.rs:2806`, `natives/mod.rs:362` |
| 6 | **Script limits** are 5,000,000 loop iterations per bar (a count, not the 500 ms timer), strings of up to 1 M characters, 100k array or matrix elements, 50k map pairs, drawings 1–500 (polylines 1–100, tables 40), 10k order-fill recalculations per bar, and parser nesting depth 512. | `run.rs:28-30`, `run.rs:634`, `natives/collections.rs:44` |
| 7 | **Enums are strings.** A member's runtime value is its title. `E.a == "First"` is true, and two enums with the same titles compare equal. | `compile.rs:2721-2728`, `tests.rs:917` |
| 8 | **Libraries** resolve only by the library title (the middle path segment). For user libraries, the publisher and version are ignored. `export` is parsed and then dropped, so non-exported functions are reachable as `alias.f`. Library methods are registered globally, not under the alias. Two TradingView libraries are bundled (MPL-2.0). | `compile.rs:1704-1805`, `parser.rs:305`, `libs.rs` |
| 9 | **Diagnostics** carry only a 1-based line, with no column. There are no warnings. Compiling stops at the first error. A runtime error halts the study for good. | `lib.rs:196`, `run.rs:1850`, `run.rs:1977` |
| 10 | **Test evidence.** The 87-script corpus is compared against OpenTern's **own Rust built-ins**, not against TradingView exports (those are private and switched on by an environment variable). The only TradingView-derived evidence in the repo is the four order-fill oracles and one embedded TradingView Replay capture. | `tests/conformance.rs:1-5`, `tests/oracles/order_fills/README.md` |
| 11 | Joseph's current migration proposal says Pine is to be **removed**, not ported. A port reverses that decision, and the proposal must be updated first. | `docs/migration/OPENTERN_RUST_MIGRATION_PROPOSAL.md:100,519-526` |

---

## 1. Architecture

### 1.1 Pipeline

```
source ─► lexer::lines ─► parser::Parser::program ─► compile::compile ─► compile::meta
          (logical lines)   (ast::Stmt/Expr)          (Program: E/S tree,  (&'static Meta for
                                                        layouts, inputs,     the series runtime)
                                                        plots, funcs)
                                   │
Script { prog: Arc<Program>, meta } ─ factory() ─► PineStudy::new ─► Study::step per bar (run.rs)
```

| Stage | Entry point | What it does |
|---|---|---|
| Entry | `lib.rs:368` `compile()` | Runs `compile_here` on a thread with a 32 MB stack (`lib.rs:373`). Strips a BOM, then lexes, parses, compiles and builds the meta. |
| Version | `lib.rs:415` `version_of` | Scans the first 30 lines for `@version=N`. Defaults to **5** when missing; TradingView defaults to 1. |
| Lexer | `lexer.rs:205` `lines` | Hand-written, one physical line at a time (`lex_line`, `lexer.rs:32`). Produces `Line { indent, toks, line }`. Joins continuation lines (§1.2). |
| Parser | `parser.rs:214` `Parser::new`, `:235` `program` | Recursive descent over logical lines. Blocks are lines indented exactly one level deeper (`sub_block`, `parser.rs:258`). Top-level commas split statements (`split_commas`, `parser.rs:130`). Depth is limited to 512 (`parser.rs:11`). |
| AST | `ast.rs:4` `Expr`, `ast.rs:63` `Stmt` | 19 expression kinds and 15 statement kinds. `if`, `switch` and loops can be expressions. |
| Compiler | `compile.rs:745` `compile` | Resolves names to slots, folds constants, gives each built-in call its own state slot (`nat`, `compile.rs:2782`) and each user-function call site its own frame. Reads the declarations into the `Program` (`compile.rs:416`). |
| Meta | `compile.rs:872` `meta` | Builds an `opentern_series::study::Meta` and **leaks it** (`Box::leak`, `leak()` at `compile.rs:867`) to get `&'static`. |
| Runtime | `run.rs:1483` `PineStudy`, `run.rs:1975` `impl Study` | Runs the root block once per bar on the `opentern-series` `Study` trait (`crates/series/src/study.rs:871`). |

### 1.2 Lexing and layout rules (`lexer.rs`)

- Tokens are `Ident`, `Int`, `Float`, `Str`, `Color(0xRRGGBBAA)` and `Op` (30 operators, `lexer.rs:27`). `//` starts a comment, so annotations are dropped, except that `version_of` reads `//@version`.
- A line continues the previous one if the previous line ended inside brackets or on an operator, comma, `and`, `or` or `not` (`ends_open`, `:148`), or if its indent is not a multiple of 4 (`:228`).
- A string left open at the end of a line can wrap onto the next line, if that line is indented (v6 behaviour, `:211-219`).
- Tabs count as 4 spaces. The indent level is `spaces / 4` (`:236`).
- Number literals may contain `_`. An integer too large for `i64` becomes a float (`:115-122`).
- `#RRGGBB` and `#RRGGBBAA` colour literals are supported.
- Escape sequences: only `\n` and `\t`. Any other escaped character is kept literally.
- Leniencies: identifiers may use any Unicode letter (`is_alphabetic`), and `!` is accepted as `not` (`parser.rs:839`).

### 1.3 Compiled program representation (`compile.rs`)

| Type | Line | Role |
|---|---|---|
| `E` | 103 | Expression node. Main variants: `K(V)` constant; `L`/`LH` local slot and its history; `G`/`GH` root-frame slot read inside a function; `Bar`/`BarH` OHLCV fields; `In`/`InSrc` inputs; `Bin`; `And`/`Or` with a lazy flag; `Tern`; `If`; `Switch`; `Call{f,site}`; `Nat{f,site}` for built-ins; `HistOf{slot}` (`[]` on an arbitrary expression, using a hidden slot); `Get`/`New` for UDTs; `Method`, resolved at run time; `Loop`; `Security`. |
| `S` | 250 | Statement. `Let`, `Var` (covers both `var` and `varip`), `LetTuple`, `Set`, `SetField`, `For`, `ForIn`, `While`, `Break`, `Continue`, and the output statements `Plot`, `Arrow`, `ColorPlot`, `Candle`, `FillColor` and `AlertCond`. |
| `Block` | 318 | `Vec<(u32 line, S)>`. The line is stored for runtime errors. |
| `Layout` | 322 | What a frame needs: slot count, history length per slot, number of built-in state slots, call sites, security sites and `varip` slots. |
| `Func` | 335 | Name, parameters, body and `Layout`. A function is compiled **once per definition**. A function containing `request.security` that depends on its arguments is compiled again for each call (`instance`, `:2397`, capped at `MAX_INSTANCES` = 4000, `:529`). |
| `TypeDef` | 343 | UDT field names, declared types and the indices of `varip` fields. |
| `MethodSite`/`MethodCand` | 168/183 | Candidate user methods, each with its own call site and compiled defaults, plus the built-in families (`natives::NativeMethods`). One is picked at run time from the receiver. |
| `Sec`/`SecBody` | 204/227 | A `request.security` call. Its body is a prelude of the script's own statements (picked by `slice.rs`) plus the expression, run on the other series' bars. |
| `Program` | 416 | The whole compiled script: kind, version, title, props JSON (strategy), inputs, plots, hlines, fills, alert conditions, funcs, types, root block, layout, `bar_hist`, drawing limits, timeframe, the late-compiled request bodies, and a variable list for the debugger. |
| `Cx` | 639 | Compiler state: scopes, frames, overloads, methods, enums, library prefix, known constants and input expressions, and the inferred types of slots. |

Name resolution order in `Cx::name` (`compile.rs:2690`):
local or global slot, then bar field, then built-in variable (`NatDef.var`),
then version-aware constant (`constant_in`, `:1239`), then library constant,
then enum member, then `obj.field` path, then v3/v4 fallbacks.

### 1.4 Values and heap

- `V` (`value.rs:9`) is one of `Na`, `Bool`, `Int(i64)`, `Float(f64)`, `Color(u32)`, `Display`, `Str(Arc<str>)`, `Tuple(Arc<[V]>)` or `Ref(u32)`.
  - A NaN float also counts as `na` (`is_na`, `:29`).
  - `truthy` (`:78`): `na` and 0 are false.
  - `equals` (`:117`): any comparison with `na` is false. `same` (`:131`) treats `na` as equal to `na`; `switch` and map keys use it.
- `Heap` (`heap.rs:155`) is a `Vec<Option<Arc<Obj>>>` with a free list.
  - `Obj` (`:89`) covers `Array`, `Slice` (a live view of another array), `Map`, `Matrix`, `Udt`, and the drawings `Label`, `Line`, `Box`, `Table`, `Linefill` and `Polyline`.
  - `PineMap` (`:40`) keeps insertion order: parallel key and value vectors plus a `HashMap<Key, index>`. `Key::of` (`:24`) stores whole-number floats as integer keys.
  - Mark-and-sweep GC runs between bars when `allocated > max(4096, live_after_gc)` (`:544-584`). Drawings and the deleted-but-still-referenced handles in `dead` are roots, so a stale handle never reaches a new object.
  - Drawing caps: `draw()` drops the oldest drawing of a kind once it goes over that kind's limit (`:253`).
- `Frame` (`run.rs:81`) holds one frame's runtime state:
  - `v`: slot values. `hist`: an optional `Ring<V>` per slot. `touched`: the bar number on which each slot was last set.
  - `inited`: per-slot flag that `var` has run.
  - `st`: built-in state (`natives::ta::Ta`). `calls`: child frames, one per call site, created on first use. `secs`: security contexts.
- `G` (`run.rs:275`) holds the rest of the running state:
  - the bar ring, index, `forming` and `loaded`;
  - the broker (`opentern_engine::Broker`), the heap and the output buffers;
  - logs (capped at 500) and alerts;
  - feed bookkeeping for requests.

### 1.5 Execution core (`run.rs`)

- `X::eval` (`:651`) is a recursive match over `E`. Rare variants are split out into `eval_rest` (`:707`), and the call arms are marked `#[inline(never)]`. This keeps the stack frame of the recursive hot path small.
- `X::stmt` (`:1156`) runs statements. `break` and `continue` travel as `Err(Stop::Break/Continue)` (`:608`).
- User calls (`call_user`, `:934`) take the call site's child frame, write the arguments into the first slots, and run the body with the root frame as `globals`.
- Commit (`Frame::commit`, `:139`) runs at the end of each bar. It pushes into history only the slots that were `touched` on that bar, and recurses into the call sites that ran. Function locals therefore gain history only on bars where the function was called, as in Pine.

### 1.6 Performance techniques

| Technique | Where |
|---|---|
| Names resolved to `u16` slots; each user call site gets its own preallocated child frame | `compile.rs:1422`, `run.rs:934` |
| Constant folding of operators, ternaries with a constant condition, and **pure built-ins** with constant arguments, which are run at compile time on a scratch `G` | `compile.rs:2482-2540`, `compile.rs:2795-2802` |
| History rings only for slots that are read with `[]`, each sized to the largest constant offset | `compile.rs:1435`, `run.rs:93-103` |
| Bar ring sized to the deepest bar reference (`bar_hist`) | `compile.rs:1440`, `run.rs:327` |
| Copy-on-write heap (`Arc::make_mut`), so cloning a study for each tick copies pointers only | `heap.rs:307` |
| Rollback restores only the heap places changed since the bar began (`changed`, `changed_mark`) | `heap.rs:318-356` |
| A recalculation snapshot leaves out the history rings, then takes them back (`snapshot`, `take_hist`) | `run.rs:156-187` |
| `SmallVec<[V; 6]>` for call arguments | `run.rs:623` |
| Binary operators with a constant operand compare in place, without cloning strings | `run.rs:661-668` |
| A window built-in whose length changes per bar replays from a stored input history of at most 5000 bars, instead of recomputing everything | `natives/ta.rs:34-60` |
| Amortized GC | `heap.rs:544` |

Measured figures in `docs/design.md:431`: Pine over 100k bars, release build,
on a throttled laptop. Supertrend 72 ms; RSI, MACD, DMI and Ichimoku 155–175 ms;
about 77 ns of fixed cost per bar and about 40 ns per simple statement.

Hot spots worth fixing in a port:
- UDT field access looks the field name up at run time, a linear search per access (`E::Get(_, Arc<str>)`, `run.rs:908-931`).
- User-method dispatch scores every candidate on every call (`fits`, `run.rs:1066`).

---

## 2. Execution model as implemented

### 2.1 Bars, realtime and rollback

How the series runtime steps a study (`crates/series/src/study.rs:1302-1384`):
- Every bar except the last is final. It is stepped once on the `committed` study.
- The last bar is stepped on `committed.clone_box()`. If that bar is forming, the clone is kept as `forming`.
- On the next tick, a fresh clone of `committed` is made. Before it is stepped, `carry_bar` copies `varip` state from the previous forming clone (`PineStudy::carry_from`, `run.rs:1947`).
- When the bar closes, the closed bar is stepped once more on `committed`, after carrying from the last forming clone. A test confirms this extra run (`hunt.rs:1949` `varip_survives_ticks`).

| Pine rule | Implementation | Status |
|---|---|---|
| Non-`var` variables are reinitialized on each run | `S::Let` on every execution | OK |
| `var` reverts to its last committed value on each tick | The forming clone is thrown away | OK |
| `varip` keeps its value across ticks | `Frame::carry` copies `varip` slots, recursing into call sites (`run.rs:117`) | **Partial**: scalars only. Values holding `V::Ref` or `V::Tuple` are skipped (`run.rs:120`), so a `varip` array, map or UDT is reset on every realtime tick. |
| `varip` UDT fields | `TypeDef.varip_fields`; kept through `Heap::rollback` (`heap.rs:526`) | Only during order-fill recalculations, not across realtime ticks |
| Plots and drawings replaced on each tick | Outputs come from the clone | OK |
| Logs and alerts not rolled back | They live in the clone's `G`, which is thrown away on the next tick | Not traced: the app may collect them from the forming clone. Check during the port. |
| Runtime error halts the script | `PineStudy.error` set; `step` returns immediately from then on (`run.rs:1977`) | OK |

### 2.2 barstate (`natives/mod.rs:708-720`)

| Variable | Implementation | Deviation |
|---|---|---|
| `isfirst` | `index == 0` | — |
| `islast` | `forming \|\| index + 1 == count` | — |
| `ishistory` / `isrealtime` | `realtime = forming \|\| index + 1 >= loaded` (`:965`) | — |
| `isconfirmed` | `!forming` | — |
| `islastconfirmedhistory` | `!realtime && index + 2 == loaded` | — |
| `isnew` | **always `true`** | Should be false on the second and later ticks of a realtime bar |

### 2.3 calc_on_every_tick and calc_on_order_fills (`run.rs:1790-1945`)

- **Indicators** run on every tick of the forming bar.
- **Strategies without `calc_on_every_tick`** do not run on a forming bar. Their outputs are reset (`run.rs:1814-1821`, `:1834-1838`). The closing run happens when the bar is confirmed.
- **`calc_on_order_fills`** is handled by `fill_bar` (`:1878`):
  1. The broker walks the bar's price path in fill groups (`next_bar_fill_group`).
  2. After each group, the script runs again from a snapshot of the committed state (`Frame::snapshot` plus a heap clone). Before each re-run, `varip` values and the heap are restored with `retain_varip` and `Heap::rollback`.
  3. A separate "ordinary" closing run follows.
  4. Orders filled by `process_orders_on_close` do not trigger another run.
  5. At most 10,000 executions per bar (`MAX_FILL_EXECUTIONS`, `:30`).
- Across realtime ticks, `resume_fill_bar` keeps the broker's position along the price path (`run.rs:1953-1963`).
- Known differences from TradingView, from `tests/oracles/order_fills/README.md`:
  - OpenTern runs 4 passes on the public repro bar where TradingView runs 3.
  - `conditional_state` reports `sameSize`: TradingView keeps a `var` array and its `varip` alias apart; OpenTern shares one object between them.

### 2.4 History references and max_bars_back

- `[n]` with a constant `n` reserves exactly `n` past values for that slot (`compile.rs:2806-2875`). A non-constant `n` reserves 5000 (`DYN_HIST`).
- `[n]` on a bar field uses the bar ring (`BarH`). On an `input.source` it reads that source's history (`InSrcH`).
- `[n]` on any other expression (a function call, `p[1]` on a UDT, and so on) stores the value in a hidden history slot (`HistOf`). The hidden slot is written on every evaluation and read back immediately.
- Offsets:
  - A negative constant offset is a compile error (`compile.rs:2813`).
  - A negative runtime offset is a runtime error (`run.rs:642`).
  - An `na` offset reads `na`.
  - An offset beyond the buffer reads `na`.
- `max_bars_back()` and the declaration argument `max_bars_back` are accepted and ignored (`natives/mod.rs:362`; for strategies the argument is stored in the props JSON).
- Deviations from TradingView:
  - TradingView sizes buffers from the first 244 bars and **restarts** the script with a bigger buffer when needed. A realtime overflow is RE10143. OpenTern never errors here and silently returns `na` beyond 5000 bars of dynamic offset.
  - TradingView v6 rejects `[]` on literals, constants and UDT fields. OpenTern accepts all three: a literal returns itself, and `p[1].x` works (`hunt.rs:1655`).

### 2.5 Script limits and runtime errors

| Limit | OpenTern | TradingView docs |
|---|---|---|
| Loop budget | 5,000,000 iterations per bar, summed over all loops (`run.rs:28`, `tick()` `:1135`) | 500 ms per loop per bar |
| String length | 1,000,000 characters (`run.rs:634`) | not stated |
| Array or matrix elements | 100,000 (`natives/collections.rs:44,72,207,536`) | 100,000 |
| Map pairs | 50,000 (`collections.rs:489,526`) | 50,000 |
| Drawings | default 50 per kind; `max_*_count` clamped to 1..500, polylines 1..100 (`compile.rs:4075-4078`); tables capped at 40 (`compile.rs:795`) | 50 default, 500 hard cap (polylines 100); 9 tables |
| Plot count (64) | not enforced | 64 |
| Variables per scope (1,200), compiled tokens, request count (40/64) | not enforced | enforced |
| Compile nesting | 512 levels (`parser.rs:11`); compile thread stack 32 MB | n/a |
| Copies of functions made for `request.security` | 4000 (`compile.rs:529`) | n/a |
| Logs | last 500 lines (`run.rs:382`) | n/a |
| Memory | no global cap; per-collection caps plus GC | not stated |

Runtime errors are `Stop::Err(String)`. The current statement's line is kept in
`G.line`, set per statement in `exec` (`run.rs:1147`), and is turned into
`Error::at(line, msg)` (`run.rs:1845-1851`). An error inside a function reports
the line inside the function body; the call site's line is not reported.
`runtime.error(msg)` is supported (`natives/mod.rs:341`).

---

## 3. Language feature checklist

Status: **I** = implemented, **P** = partial, **M** = missing.

### 3.1 Script structure and versions

| Feature | Status | Where | Notes |
|---|---|---|---|
| `//@version=N` | P | `lib.rs:415` | Defaults to 5 when absent (TradingView: 1). Versions 3, 4, 5 and 6 behave differently; v1/v2 are treated loosely. |
| `indicator` / `strategy` / `library` declarations, exactly once | I | `compile.rs:3977` | Arguments must be constants. `study()` (v4) is allowed below v6. A missing declaration is an error (`compile.rs:821-825`). |
| Requirement that an indicator calls an output | M | — | Not checked |
| Annotations `//@description`, `//@function`, `//@param`, `//@returns`, `//@type`, `//@field`, `//@enum`, `//@variable`, `//@strategy_alert_message` | M | `lexer.rs:42` | Dropped with the comments; no documentation metadata is kept |
| Line wrapping (inside brackets, after an operator, indent not a multiple of 4) | I | `lexer.rs:226-233` | |
| Several statements on one line (`a = 1, b = 2`) | I | `parser.rs:214-232` | |
| Wrapped strings (v6) | I | `lexer.rs:211` | |
| Triple-quoted strings | M | — | Mentioned by the fetched docs summary (unverified) |
| `//#region` | n/a | — | Comment only |

### 3.2 v5 and v6 differences

| v6 rule | Status | Where |
|---|---|---|
| Lazy `and`/`or` in v6; strict in v5 | I | `compile.rs:2503`, `run.rs:675-688` |
| Constant int division gives a fraction in v6; v5 truncates | I | `compile.rs:2509-2516` (v5 folds const int/int); at run time int/int always gives a float (`run.rs:563-569`) |
| `for` end bound re-evaluated each iteration in v6 | I | `run.rs:1258` |
| bool never `na`; missing history or an unmatched `if`/`switch` gives `false` | **P** | Comparisons always return `Bool`, but `b[1]` on bar 0, an `if` without `else` and a `switch` without a default all return `V::Na` (`run.rs:105-113`, `:741`, `:760`). `V::Na` is falsy, so `if b[1]` behaves, but `b[1] == false` is false. |
| No implicit int/float to bool | M | `truthy()` accepts numbers; no compile error |
| `na()`, `nz()`, `fixnan()` reject bool | M | `natives/mod.rs:290-320` accept anything |
| `[]` not allowed on literals, constants or UDT fields | M | accepted |
| A parameter passed twice is an error | I | `args.rs:9-37` (an error in every version) |
| v6 colour constants (`red`, `teal`, `yellow`) and label text white | I | `compile.rs:1239`, `natives/draw.rs:377` |
| `dynamic_requests` | P | Accepted and ignored (`compile.rs:1089`); requests are always dynamic |
| `when=` removed from strategy calls | not checked | natives |
| `timeframe.period` with a multiplier (`"1D"`) | I | `lib.rs:259` → `natives::tf_string(tf, version)` |
| Margin defaults and exit-level rules by version | I | `pine_version` passed to the broker in props (`compile.rs:834-837`) |
| v3/v4 compatibility (`iff`, `offset`, unprefixed names, `input(type=)`, `resolution`, `study`, v3 bare constants) | I | `compile.rs:1253-1290`, `:2978-3014`, `:4055-4061` |

### 3.3 Identifiers, operators and declarations

| Feature | Status | Where | Notes |
|---|---|---|---|
| Identifiers | I | `lexer.rs:127` | Accepts Unicode letters. Soft keywords (`type`, `method`, `to`, `by`, …) can be used as names (`parser.rs:117`). `var` and `switch` can be used as names in v3/v4 (`parser.rs:443`). |
| Arithmetic `+ - * / %` | I | `run.rs:504-606` | `na` propagates. x/0 gives `na`. `%` is a truncating remainder. int overflow wraps. `+` on a string concatenates, and turns `na` into "NaN". |
| Comparison | I | `run.rs:515-546` | `==` with `na` is false and `!=` with `na` is true. Strings compare lexically. |
| Logical `and`/`or`/`not` | I | `run.rs:675-688` | |
| Precedence | P | `parser.rs:734-871` | `not` binds looser than comparisons, so `not a == b` parses as `not (a == b)`. TradingView puts unary `not` above `*`. Everything else matches. |
| Ternary `?:` | I | `parser.rs:739` | Right-associative. Only the chosen branch is evaluated (`run.rs:689`), so a `ta.*` call in a branch sees only some bars, as in Pine. |
| `=`, `:=`, `+= -= *= /= %=` | I | `parser.rs:497-537` | `:=` on an undeclared name is an error (`compile.rs:1553`). |
| `var` / `varip` | I/P | `S::Var`, `run.rs:1163` | See §2.1 for the `varip` object gap |
| Type keywords (`float x = …`, `array<float> a`, `float[] a`, `lib.Type t`) | I | `parser.rs:157` | Used for inference and overloads. `float x = 5` turns the constant into 5.0 (`compile.rs:1892-1896`). |
| Qualifiers `const`/`simple`/`series` | P | `parser.rs:108,159` | Parsed and mostly ignored. `simple`/`series` only mark the variable as chart-qualified for the input "active" logic. There is no qualifier lattice and no checking. |
| `_` discard | I | `compile.rs:1449`, `:1948` | |
| Redeclaring a name in the same scope | M | `compile.rs:1448` | Silently overwrites; TradingView gives a compile error |
| Shadowing warnings | M | — | There are no warnings at all |
| Value-type global changed inside a function | I | `compile.rs:1544-1550` | Compile error, as in Pine |
| Use before declaration | I | `compile.rs:2761` | "Unknown name" |

### 3.4 Control flow

| Feature | Status | Where | Notes |
|---|---|---|---|
| `if` / `else if` / `else`, as a statement and as an expression, including tuple branches | I | `parser.rs:703`, `run.rs:733-743` | No `else` gives `na` (v6 expects `false` for bool) |
| `switch` with and without a subject, default `=>`, inline or block bodies | I | `parser.rs:667-694`, `run.rs:743-760` | Matching uses `same`, so `na == na` matches |
| `for i = a to b [by s]` | I | `run.rs:1234-1281` | Direction is fixed from `a` and `b`. The step is the absolute value; a step of 0 is an error. Float bounds work. An `na` bound runs nothing. |
| `for x in` / `for [i, x] in` arrays, maps and matrices | I | `run.rs:1282-1340` | Arrays are read live, so pushes during the loop are seen (`hunt.rs:2294-2299`). Maps are snapshotted, so changing a map during iteration is not an error. Matrix rows come as new arrays. |
| `while` | I | `run.rs:1341` | |
| `break` / `continue` | I | `run.rs:1353` | |
| Loops as expressions (last iteration's value) | I | `ast.rs:33`, `parser.rs:664` | |
| `once` | M | — | Named only by the fetched summary; unverified that it exists in Pine |
| Output calls not allowed in local blocks or functions | I | `compile.rs:3923` | |

### 3.5 Functions, tuples and methods

| Feature | Status | Where | Notes |
|---|---|---|---|
| Single-line and multi-line user functions | I | `parser.rs:394-430`, `compile.rs:2307` | |
| Top-level only | I | `compile.rs:2315` | |
| No recursion | I | `compile.rs:2331-2333` | A function is registered after its body, so a self-call is "Unknown function" |
| Defaults must be constants or built-in series | I | `compile.rs:2317-2328` | |
| Named and positional arguments | I | `args.rs:9` | Duplicates, unknown names and too many arguments are errors. `IGNORED_ARGS` (`compile.rs:1077`) are dropped. |
| Separate state and history per call site | I | `compile.rs:3184-3187`, `run.rs:934` | |
| Overloads | P | `compile.rs:3132` | Chosen at compile time by binding plus a cost over **inferred** argument types. Where a type cannot be inferred it costs 1 and nothing is rejected. |
| Tuples (`[a, b] = f()`, tuple from `if`/`switch`/function) | I | `parser.rs:455-497`, `run.rs:1173` | An `na` tuple fills every slot with `na`. Same-qualifier rule not checked. |
| User methods (`method f(Type this, …)`) | I | `parser.rs:394`, `compile.rs:3228` | Picked **at run time** by the receiver's type (`run.rs:961-1065`). An untyped first parameter is accepted (`This::Any`); TradingView requires a type. |
| Built-in methods (`arr.push`, `m.get`, `line.set_x1`, `str`/`color`/`math` methods) | I | `natives/mod.rs:195-230` | |
| A method called as a function (`f(x, …)`) | I | `compile.rs:2971-2976` | |
| User method overriding a built-in of the same name | I | `run.rs:996-1013` | A matching user method wins |

### 3.6 Types: UDTs, enums and collections

| Feature | Status | Where | Notes |
|---|---|---|---|
| `type` with typed fields and defaults | I | `parser.rs:325-354`, `compile.rs:1660` | Defaults are compiled again at each `new()` call (`compile.rs:3191`) |
| `varip` fields | P | `compile.rs:1671` | Survive fill recalculations, not realtime ticks |
| `T.new(...)` positional or named; `T.copy(o)` and `o.copy()` (shallow) | I | `compile.rs:3191`, `:2936-2939`, `run.rs:1015-1019` | |
| Nested field read and assignment, including compound (`p.q.v += 1`) | I | `compile.rs:1551-1574`, `run.rs:1205` | |
| Field-name check | P | `compile.rs:2772` | Only checks that *some* type has a field with that name; the per-type check happens at run time |
| Reading a field of `na` | I | `run.rs:929` | Runtime error |
| `enum` with titles, `input.enum`, `str.tostring(member)` | I | `parser.rs:356`, `compile.rs:1681`, `:3646-3680` | Duplicate titles are an error |
| Enum type identity and ordering rules | **P** | `compile.rs:2721-2728` | Members **are** title strings. They compare equal to strings and to members of other enums with the same titles. |
| `array<T>`, `map<K,V>`, `matrix<T>`, `T[]` | I | `parser.rs:180-205`, `:948-975` | The element type is used only as a hint for inference and dispatch |
| Negative array indices (v6) | I | natives (`hunt.rs:1679`) | |
| Shallow `copy`; slices as live views | I | `heap.rs:592`, `heap.rs:89-99` | |
| Element limits | I | §2.5 | |
| Rule that collections cannot nest | M | — | Not checked |
| `chart.point` | I | `run.rs:12-13` | Built-in object with fields `index`, `time` and `price` |

### 3.7 Type system

| Feature | Status | Notes |
|---|---|---|
| Static types and qualifier lattice | **M** | Dynamic values plus `Cx::infer` (`compile.rs:2003`), which is used for overloads, methods, `for…in` element types, input titles and `chart.point` detection |
| int widened to float | I | At run time (`V::f()`) |
| Casts `int()`, `float()`, `bool()`, `string()`, `color()` | I | `natives/mod.rs:324-340`. `int()` truncates. `bool()` uses truthiness. `color()` passes its argument through. |
| `na` handling: `na()`, `nz()`, `fixnan()` | I | `natives/mod.rs:290-320` |
| Input-qualified tracking (for `active=`, `display=`, hline and plot offsets) | I | `compile.rs:2194-2296`. Without a type checker this approximates the `input` qualifier. |

---

## 4. Libraries

### 4.1 How `import` resolves (`compile.rs:1704-1805`)

1. **Parsing.** `import a/b/c as x` is joined back into a path string. Without `as`, the alias is the second segment (`parser.rs:306-323`).
2. **Bundled first.** `libs::bundled(path)` (`libs.rs:15`) matches the whole path.
   - `TradingView/ta/1`…`/9` all map to `ta/9` ("newer versions of `ta` only add to older ones").
   - `TradingView/RelativeValue/3` matches only version 3.
3. **User libraries next.** `Env.libraries` is a list of `(title, source)`. The app fills it by scanning the scripts folder for `.pine` files whose `library("Title")` parses (`crates/app/src/pine_host.rs:127-137`, `lib.rs:395 library_title`). Matching uses **only the middle segment**: the publisher and version are ignored.
4. **Errors.**
   - An unknown library says so.
   - A wrong bundled version says "OpenTern includes X, not Y" (`libs.rs:25`).
   - A cycle is detected through `importing` (`compile.rs:1726`).
   - An error inside a library is reported at the import line as `In the library "N" (line L): …`.
5. **What is imported.** The library's own top level is walked (`compile.rs:1736-1789`):
   - Functions are registered as `alias.f`.
   - **Methods are registered globally** without the alias.
   - Types and enums become `alias.T`.
   - Nested imports are followed.
   - Single, never-reassigned, constant-like declarations become `alias.NAME` constants (`lib_consts`).
   - Everything else in the library's top level is skipped.
6. **Export rules.** `export` is parsed and then discarded (`parser.rs:305`). No export rule is enforced: typed parameters, no `input.*`, no `const` parameters and so on. Non-exported functions are reachable as `alias.f`; only unprefixed access fails (`tests.rs:923-927`).
7. **Resolution inside a library.** While a library compiles, its own names resolve to `alias.name` through `lib_prefix` and `in_lib` (`compile.rs:1807`). Default arguments and UDT defaults are compiled in the library's context (`default_arg`, `compile.rs:2471`).

### 4.2 The MPL-2.0 files

| File | Contents |
|---|---|
| `libs/TradingView/ta-9.pine` (48.8 KB) | TradingView's `ta` library v9 (2024-11-26), unmodified, MPL-2.0 header "© TradingView". Imports `TradingView/RelativeValue/3`. 47 `export`s, including `ao`, `aroon`, `atr2`, `cagr`, `changePercent`, `coppock`, `dema`, `dema2`, `ema2`, `dm`, `donchian`, `eom`, `frama`, `ft`, `highestSince`, `ht`, `ichimoku`, `ift`, `kvo`, `lowestSince`, `pzo`, `relativeVolume`, `requestUpAndDownVolume`, `requestVolumeDelta` (both use `request.security_lower_tf`), `rma2`, `rms`, `rwi`, `stc`, `stochFull`, `stochRsi`, `supertrend`, `supertrend2`, `t3`, `t3Alt`, `tema`, `tema2`, `trima`, `trix`, `szo`, `uo`, `vhf`, `vi`, `vStop`, `vStop2`, `vzo`, `williamsFractal` and `wpo`. |
| `libs/TradingView/RelativeValue-3.pine` (10.9 KB) | TradingView's `RelativeValue` v3, MPL-2.0. Contains the UDT `collectedData`, the non-exported methods `maintainArray` and `calcAverageByTime`, `export calcCumulativeSeries` and two `export averageAtTime` overloads. It exercises UDTs, methods, overloads, `array<UDT>` and `var`. |
| `src/libs.rs` (31 lines) | The table of bundled libraries (`BUNDLED`, `:6`), `bundled()` and `bundled_versions()`. The file itself has no license header. It embeds the two `.pine` files with `include_str!`, so any binary built from it contains MPL-2.0 source. The notice is in `THIRD-PARTY-LICENSES.txt:1294`. |

The two `.pine` files are useful integration fixtures. They exercise imports,
nested imports, overloads, methods on library types and `request.*` inside
library functions. `tests.rs` `tradingview_ta_matches_builtins` checks them
against built-ins.

---

## 5. Diagnostics

- **Error type.** `Error { line: usize, message: String }` (`lib.rs:196`). It displays as `Line N: msg`, or just the message when the line is 0.
  - The message is plain English, often with a fix ("Indent blocks by 4 spaces (or one tab)", "Did you mean ta.sma()?").
  - There are no error codes and no columns.
- **Lexer and parser errors** carry the logical line's starting physical line. The parser uses `Cursor::err` (`parser.rs:91`). A wrapped statement reports its first line.
- **Compile errors** use `Cx.line`, set per statement (`compile.rs:1395`).
  - Errors inside libraries are wrapped (`compile.rs:1794-1804`).
  - Compiling stops at the first error.
  - The compiler emits **no warnings**.
- **Runtime errors**: see §2.5. Examples:
  - division by zero gives `na`, not an error;
  - out-of-range array index, `pop` on an empty array, field of `na`;
  - "A loop ran more than 5000000 times on one bar. Is it endless?";
  - "Opentern couldn't recalculate this bar after an order fill.".
- **Non-fatal notes** go to the script log. For example, `use_bar_magnifier` is not simulated (`run.rs:1535-1537`).
- **`hunt.rs`** is `#[cfg(test)]` (`lib.rs:426-427`), so it is not a runtime module. Its header reads "Bugs found by reading the engine against the Pine manual, each with the script that showed it". It holds 90 regression tests.
  - Table-driven language cases: `the_language` (`hunt.rs:1642`) and `what_the_manual_says` (`:2272`).
  - Realtime checks: `varip_survives_ticks` (`:1949`), `history_ends_once` and `forming_bar_matches_history`.
  - Request, session, input and strategy edge cases.
  - Two harnesses:
    - `a_folder_of_scripts` (`:1329`) runs every script in `tests/scripts` (or `$PINE_DIR`) on 1-hour crypto, US daily and NSE 15-minute data. Each script must compile and run, and `live_differs` (`:594`) must find that every closed bar is identical whether fed from history or tick by tick.
    - `survey` (`:2177`, ignored by default) prints one line per script for a folder of third-party scripts.

---

## 6. Tests

| File | What it proves | How the expectations were made |
|---|---|---|
| `src/lexer.rs:244`, `src/parser.rs:1030+`, `src/args.rs:47` | Tokens and wrapping; statement forms; deep nesting gives an error, not a stack overflow (`deep_nesting_is_an_error_not_a_crash`); `<` comparisons are not generics; argument binding | Hand-written |
| `src/tests.rs` (50 tests) | Core semantics: `var` versus plain variables; history of variables and expressions; per-call-site state; laziness by version; tuples; strings and time; inputs to settings; errors carry line numbers; forming-bar rollback; strategies; arrays, maps and matrices; UDTs and methods; drawings and limits; `request.security`; enums; libraries; the bundled `ta` library against built-ins; plot metadata; completions | Hand-written expected values |
| `src/hunt.rs` (90 tests) | Bugs found against the manual (§5) | Hand-written from the manual. Some cite TradingView behaviour ("TradingView, conditional_state oracle"). |
| `tests/conformance.rs` | `builtins_written_in_pine_match_the_rust_ports`: 86 corpus scripts, on 3000 hourly and 1500 daily random-walk bars with gaps, flat bars and zero volume, must match OpenTern's Rust built-ins (`opentern_series::builtins::by_id`) bar for bar: same `na` bars, relative error ≤ 1e-9, and colours for some. `every_corpus_script_compiles_and_runs`. Four `#[ignore]` timing benches. | **Self-referential**: the Rust ports are the reference. TradingView CSV exports ("golden") are used only when `OPENTERN_PRIVATE_CORPUS` is set, and they are not in the repo. |
| `tests/corpus/*.pine` (87) | TradingView built-in indicators, "rewritten from the docs" (`docs/design.md:232`): SMA, EMA, RSI, MACD, BB, Ichimoku, VWAP, Supertrend and others; mostly v5, a few v6 | No license headers. Their origin should be reviewed before reuse (§8). |
| `tests/scripts/*.pine` (5) | Larger scripts: `dash` (MTF dashboard and labels), `lib` (imports `TradingView/ta/9`, including inside `request.security`), `misc`, `strat2` (grid strategy, risk rules, many strategy props), `zones` (boxes and lines with limits) | Must compile, run, and match between live and history (`hunt.rs:1329`) |
| `tests/input_semantics.rs` | Input metadata: titles, ids, inline and group, display masks, confirm, tuple title inference, `active=` qualifier rules, options and choices, saved-value compatibility | Hand-written; tied to `opentern_series::study::InputSpec` |
| `tests/pending_across_updates.rs` | A realtime pending limit exit survives forming-bar updates and the confirmed bar, with and without COOF. A live bar fills like history. A close-only strategy waits for the close. | Bars are **TradingView Replay snapshots** of BYBIT:SOLUSDT 4h, 2026-11-29 (`:63-80`) |
| `tests/order_fills.rs` (24 tests) | COOF mechanics: one callback per fill group; same-tick fills; OCA cancel and reduce; pyramiding; commission and slippage; margin liquidation; `process_orders_on_close`; rollback keeps `varip` and broker state and commits history once; no duplicated results on forming-bar recomputation | Hand-written against the broker contract |
| `tests/oracles.rs` + `tests/oracles/order_fills/*.pine` | Four TradingView oracles: `closing_tick`, `shared_tick`, `conditional_state` (partly matched) and `path` | TradingView runs recorded on BYBIT:SOLUSDT.P (PR #8, Nov 2026), replayed here on synthetic bars of the same shape. Open gaps are listed in the README. |
| `tests/fuzz.rs` | Mutated corpus and script sources never panic: they compile or fail, then run 300 bars. Rounds come from `OPENTERN_FUZZ_ROUNDS`. | `opentern_core::fuzzing::text_target` |

**Fixtures to keep for a port**

- Required:
  - `tests/oracles/order_fills/*` with the README, and the Replay bars in `pending_across_updates.rs`. These are the only TradingView-derived evidence.
  - The language cases in `hunt.rs` `the_language` and `what_the_manual_says`, and the core cases in `tests.rs`. Port them as table-driven tests with expected numbers.
  - `varip_survives_ticks`, `history_ends_once`, `forming_bar_rolls_back`, and the `live_differs` history-versus-live check on `tests/scripts`.
  - `tests.rs` `libraries`, `enums` and `tradingview_ta_library`, plus the two bundled libraries, as import fixtures.
  - The fuzz harness, re-targeted at `cargo-fuzz` or `proptest`.
- Conditional:
  - `tests/corpus`, but only once Joseph has its own reference (Joseph `crates/indicators` or real TradingView exports). On its own, OpenTern's conformance proves "Pine engine equals OpenTern's Rust ports", not equality with TradingView.
  - `input_semantics.rs`, once rewritten against Joseph's input model.

---

## 7. Dependencies used by the core

Production code only; test-only uses are listed at the end.

**`opentern-core`**
- `Bar` (OHLCV and time), `Timeframe` and `Unit`: bar data and timeframe values (`run.rs:21`, `lib.rs:246-261`, `natives/security.rs:23`, `natives/ta.rs:30`).
- `bartime::{close_in, day_of, local_day, local_day_in, market_of, open_in, DAY, date_of, days_to, midnight, session_on}`: session and calendar arithmetic for `time`, `time_close`, `G::bucket`, `G::in_hours` and daily-bar stamping (`run.rs:17-19`, `:392-446`).
- `calendar::{Market, Extended, closes_at, us_extended}`: market of a symbol, session close, US pre- and post-market for `session.is*` and `barstate` helpers (`run.rs:20`, `natives/mod.rs:976-986`, `natives/security.rs:22`).
- Tests only: `fuzzing::{text_target, rounds}`.

**`opentern-series`**
- `study::{Study, Ctx, Out, Output, Inputs, Factory, Meta, Links, sessions, parse_link, link_key, NullStudy}`: the bar-stepping contract the engine implements. Inputs come in, plots go out, plots of other indicators are linked as sources, and the forming-bar clone and carry protocol lives in `Instance` (`lib.rs:28`, `run.rs:23`, `compile.rs:13`).
- `study::{InputSpec, InputKind, InputDisplay, InputPresentation, InputCondition, PlotSpec, PlotStyle, PlotOptions, PlotInput, ShapeSpec, ShapeKind, Location, HLineSpec, FillSpec, FillBetween, FillVisibility, Format, Display, Offset, Placement, Category, ArrowSize, LineStyle, Value}`: the metadata model the compiler fills in for the settings dialog and the renderer (`compile.rs:13-17`, `value.rs:17`).
- `drawings::{Drawings, Label, Line, Linefill, PineBox, Polyline, Table, TableCell, XLoc, NO_X}`: drawing object structs stored in the heap, re-exported (`heap.rs:9,86`, `lib.rs:32`).
- `color::{Rgba, tv::BLUE}`: plot palette colours and the default (`compile.rs:12`).
- `ta::{Sma, Ema/rma, Wma, Hma, Alma, Linreg, Stdev, Dev, Extreme, Sum, Cross, Prev, Rsi, Atr, Tr, Cci, Mfi, Dmi, Sar, Stoch, Supertrend, Vwap, Vwma, Smooth, Hist, div, max, min, nz, …}`: the stateful `ta.*` primitives (`natives/ta.rs:9`; scope of the natives study).
- Tests only: `builtins::by_id` and `study::Instance` (conformance).

**`opentern-engine`**
- `Broker` and `Props`: the strategy broker emulator, its fill path (`begin_fill_bar`, `next_bar_fill_group`, `resume_fill_bar`, `finish_fill_bar`), and properties parsed from the `strategy()` JSON (`run.rs:22`, `:1525-1529`).
- `Order`, `OrderKind`, `OcaType`, `Trade`, `Lot`, `QtyType`: `strategy.*` natives (`natives/strategy.rs:7`).
- `min_qty_for(kind)`: the default `syminfo.mincontract` (`lib.rs:293`).

Other crates: `jiff` (time zones), `regex` (`str.match`), `serde_json`
(strategy props), `smallvec`.

---

## 8. Porting notes

### 8.1 Self-contained (can move mostly as-is)

- `lexer.rs`, `parser.rs`, `ast.rs` and `args.rs` have no external dependencies beyond `crate::Error`.
- `value.rs` uses `Display` from series; that can be replaced with a local enum.
- `heap.rs` depends on the drawing structs only.
- `slice.rs` works on the AST only.
- The `E`/`S` tree and `X::eval` are self-contained apart from `G`.

### 8.2 Tied to OpenTern's app or data model

| Coupling | Where | Note |
|---|---|---|
| `opentern_series::study` metadata (`Meta`, `InputSpec`, `PlotSpec`, …) | `compile.rs` (inputs, plots, fills; about 1500 lines, `:3544-5060`) | The biggest rewrite. Map to Joseph's study, indicator and drawing contracts (`crates/indicators`, `crates/drawing-core`, `crates/chart-core`). |
| `Study` trait plus `Instance` forming-bar protocol (`clone_box`, `carry`, `carry_bar`, `loaded`) | `run.rs:1975`, `crates/series/src/study.rs:1302` | Rollback correctness relies on this external driver. Joseph needs an equivalent runner. |
| `opentern_engine::Broker` and its fill-path API | `run.rs:1790-1945`, `natives/strategy.rs` | COOF semantics are spread between the engine and the broker. Joseph's execution crates would need a matching emulator API. |
| `opentern_core` calendars and sessions | `run.rs`, `natives` | Swap for Joseph `market-core` calendars. Results depend on them (time, sessions, daily stamps). |
| `Env.libraries` filled from the app's scripts folder; `Env.feeds` filled by the app (`PineStudy::wanted`) | `lib.rs:236-246`, `crates/app/src/pine_host.rs` | Joseph needs a library store with real `user/name/version` resolution, and a feed provider for `request.*`. |
| Leaked `&'static Meta` (19 `leak()` call sites) | `compile.rs:867-945` | Each compile leaks memory. A long-running Joseph service must avoid this. |
| Debugger hooks (`variables`, `values`), editor `completions` | `run.rs:1564-1590`, `lib.rs:45` | App features. They are optional. |
| `ta.*` primitives in `opentern_series::ta` | `natives/ta.rs` | Joseph has its own `crates/indicators/src/ta.rs`. The port must decide which implementation is the reference. |

### 8.3 Risks

1. **No type checker.** Scripts that TradingView rejects compile here and run with dynamic semantics. If Joseph is meant to validate scripts itself (rather than run scripts known to work on TradingView), it needs a real type and qualifier pass. `docs/design.md` §6 describes one, but it does not exist.
2. **Realtime gaps.** Three gaps change behaviour on live bars:
   - `varip` objects reset every tick (§2.1);
   - `barstate.isnew` is always true;
   - offsets beyond `max_bars_back` return `na` instead of an error.

   Any live signal that uses these will differ from TradingView.
3. **v6 bool rule incomplete.** `na` can appear where v6 guarantees `false`: in history, in an `if` without `else` and in a `switch` without a default. Equality tests against `false` then behave differently.
4. **Enum-as-string** and **runtime method dispatch** both differ in type identity. Scripts that overload by enum type or rely on enum distinctness can misbehave.
5. **Libraries.** Version pinning is ignored, `export` is not enforced and methods leak into the global namespace. User libraries are found by title, so two libraries with the same title collide.
6. **Limits are counts, not time.** Five million loop iterations is not 500 ms. There is no global memory cap, only per-collection caps. For a multi-tenant Joseph service, add a wall-clock or fuel budget and a heap byte cap.
7. **Evidence is thin.** Equality with TradingView is shown only for four order-fill oracles and one Replay capture. Indicator conformance compares against OpenTern's own ports, and the TradingView golden exports are private.
8. **Licensing.**
   - Code under `crates/pine/src` is MIT.
   - The bundled `ta-9.pine` and `RelativeValue-3.pine` are MPL-2.0: keep them as separate files with their headers and notices.
   - The 87 corpus scripts carry no headers and are described as TradingView built-ins "rewritten from the docs". Put them through Joseph's `docs/migration/RIGHTS_REVIEW.md` process before copying them.
9. **Repository policy.**
   - Joseph's migration proposal says Pine is to be removed (`OPENTERN_RUST_MIGRATION_PROPOSAL.md:100,519-526`). A port needs that decision revisited.
   - Joseph's platform/strategy rule also applies: platform code, tests and docs must carry no private strategy or indicator-library content. The bundled TradingView libraries and the generic corpus are platform-level; private scripts are not.
10. **Stack depth.** Compiling needs a 32 MB stack, set up through a scoped thread. Evaluation recurses on the caller's stack, bounded by the parser's 512 limit. Keep both guards.
