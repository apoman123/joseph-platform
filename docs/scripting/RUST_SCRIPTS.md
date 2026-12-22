# Rust scripts

Indicators, alerts, strategies and filters can also be written in Rust. A
Rust script is a small crate that implements one role trait of
`joseph-script-sdk` and compiles to WebAssembly (`wasm32-unknown-unknown`).
The Rust runner (`joseph-script-runner`) executes the module in a Wasmtime
sandbox. The roles, inputs and outputs mean the same as in Python, so read
the [overview](README.md) first. Rust and Python scripts can run side by side.

> **Status.** The SDK, the runner and the build helper exist as crates
> (migration stage 4). The Rust Market service installs built modules as
> catalog scripts (see [Installing a module](#installing-a-module)); tenant
> `/v1/scripts` versions accept Python source, with `language: "pine"`
> [Pine Script](PINE_SCRIPTS.md), and with `language: "rust"` Rust source —
> validation compiles it in the offline build sandbox and runs execute
> through the existing Wasm paths, no Docker needed
> ([Tenant Rust source](#tenant-rust-source)).

## Contents

- [Roles](#roles)
- [Minimal indicator](#minimal-indicator)
- [Declarations and inputs](#declarations-and-inputs)
- [Additional series and periods](#additional-series-and-periods)
- [The context](#the-context)
- [Drawings and visuals](#drawings-and-visuals)
- [Strategies](#strategies)
- [Filters](#filters)
- [Built-in indicators](#built-in-indicators)
- [Building a guest](#building-a-guest)
- [Installing a module](#installing-a-module)
- [Tenant Rust source](#tenant-rust-source)
- [Regenerating the guest lockfile template](#regenerating-the-guest-lockfile-template)
- [Running a job](#running-a-job)
- [Limits](#limits)
- [Differences from Python](#differences-from-python)
- [Examples and tests](#examples-and-tests)

## Roles

| Role | Trait | You implement | Python base class |
| --- | --- | --- | --- |
| Indicator | `Indicator` | `on_bar(&mut self, ctx: &mut Context)` | `joseph_script.Indicator` |
| Alert | `Alert` | `on_bar(&mut self, ctx: &mut Context)` | `joseph_script.Alert` |
| Strategy | `Strategy` | `on_bar(&mut self, ctx: &mut StrategyContext)` | `joseph_script.Strategy` |
| Filter | `Filter` | `matches(&mut self, ctx: &Context) -> Result<Decision, _>` | `joseph_script.Filter` |

Every role also implements `Script`, which returns the declaration. One crate
exports exactly one role with `export_script!(indicator: MyType)` (or
`alert:`, `strategy:`, `filter:`).

The bar loop is the same as in Python. Each job creates a fresh
`MyType::default()`. The SDK calls `Script::start` once with the resolved
inputs, then `on_bar` once per bar, oldest first, after the bar has closed.
State lives on `self`. Methods return `Result<(), ScriptError>`: return an
error to stop the run, and use `?` on context calls that validate their
arguments.

## Minimal indicator

```rust
use joseph_script_sdk::{Context, Declaration, Indicator, Input, Script, ScriptError, export_script};

/// Plots the close minus the close `length` bars ago.
#[derive(Default)]
pub struct Momentum;

impl Script for Momentum {
    fn declaration() -> Declaration {
        Declaration::new("momentum")
            .title("Momentum")
            .overlay(false)
            .input("length", Input::new(10).title("Length").minimum(1.0).maximum(500.0))
    }
}

impl Indicator for Momentum {
    fn on_bar(&mut self, ctx: &mut Context) -> Result<(), ScriptError> {
        let length = ctx.inputs().length("length")?;
        let history = ctx.history();
        let value = (history.len() > length)
            .then(|| history[history.len() - 1].close - history[history.len() - 1 - length].close);
        ctx.plot("Momentum", value)
    }
}

export_script!(indicator: Momentum);
```

`Cargo.toml` of the guest crate:

```toml
[lib]
crate-type = ["cdylib"]

[dependencies]
joseph-script-sdk = { path = "../crates/script-sdk" }
```

## Declarations and inputs

`Declaration` holds the Python class attributes: `id`, `title`,
`short_title`, `description`, `category`, `overlay` and the inputs in
display order. Filters may add `metric(FilterMetric::OrderBook)` and the
other metrics, and strategies `property(name, value)` (see
[Strategies](#strategies)). The manifest serializes it in the same JSON shape as
`joseph_script.declarations`, so one catalog schema and settings dialog
serve both languages.

`Input::new(default)` takes a boolean, integer, real or text default and the
same options as Python: `.title()`, `.minimum()`, `.maximum()`, `.options()`,
`.step()`, `.group()` and `.tooltip()`, plus the typed kind and dialog
parameters: `.kind(InputKind::Int)` (one per Pine `input.*` function),
`.inline()`, `.confirm()`, `.display([DisplaySurface::StatusLine])` and
`.active(|values| ...)`; see
[Typed inputs](STRATEGIES.md#typed-inputs-and-dialog-parameters). The
default must fit the kind. Before the first bar the SDK merges
the job's params over the defaults and checks the type, bounds and options of
every declared input. A bad value fails the job with an `invalid_input`
error that names the input. Read values with `ctx.inputs().f64(name)`,
`.i64()`, `.length()` (a positive `usize`), `.bool()` and `.text()`.

## Additional series and periods

A script declares the extra series it reads with
`Declaration::request(alias, Request)`, mirroring Python's `REQUESTS`:
`Request::new("4h")` takes a resolution and has the builders `.symbol(id)`,
`.limit(n)`, `.intrabars(bool)`, `.tf_input(name)`, `.unless(field)` and
`.unless_input(name)`; it serializes to the same JSON as Python's
`Request.to_json`. `Declaration::period(tf)` declares a calendar period
(`1d`, `1w` or `1M`).

The host fetches each declared series before the run and hands the closed
bars to the guest, which reads them without future-bar leakage:

| Member | Returns |
| --- | --- |
| `ctx.request(alias, RequestField::Close)` | The `field` values of the series' bars that closed by the current bar's close |
| `ctx.request_intrabars(alias, field)` | The same, restricted to the bars inside the current chart bar (an intrabars request) |
| `ctx.closed_bar(alias)` | The newest closed bar of the series, or `None` before the first one |
| `ctx.extra_series(alias)` | Every bar of the series, for `time_ms`/OHLC reads |
| `ctx.period(tf)` | The declared period's `[start, end)` in UTC milliseconds |

`RequestField` is `Open`, `High`, `Low`, `Close` or `Volume`. An unknown
alias or field is an `invalid_input` error, like Python's.

## The context

| Member | Returns |
| --- | --- |
| `ctx.bar()` | Current bar: `time_ms`, `open`, `high`, `low`, `close`, `volume`, `is_final`, optional `end_ms`, `quote_turnover`, `trade_count`, `taker_buy_volume` |
| `ctx.history()` | Bars up to and including the current one |
| `ctx.series(PriceSource::Close)` | One price source over the history |
| `ctx.sma(PriceSource::Close, length)` | Simple average over the last `length` bars, or `None` |
| `ctx.bar_index()`, `ctx.is_first()`, `ctx.is_last()`, `ctx.is_confirmed()`, `ctx.total_bars()` | Position in the run |
| `ctx.instrument_id()`, `ctx.timeframe()` | What is being evaluated |
| `ctx.snapshot()`, `ctx.snapshot_number(key)` | Filters: the market snapshot; decimal strings are parsed |
| `ctx.plot(name, value)`, `ctx.plot_with(name, value, &Plot::color("#26a69a").style(PlotStyle::Histogram))` | A plot series; `None` or `NaN` leaves a gap |
| `ctx.alert(message, name, Severity::Info)`, `ctx.alert_condition(cond, title, message, severity)` | Alert events on confirmed bars (not filters) |
| `ctx.line(...)`, `ctx.box(...)`, `ctx.label(...)`, `ctx.table(...)`, `ctx.hline(...)`, `ctx.fill(...)`, `ctx.linefill(...)`, `ctx.bgcolor(...)`, `ctx.barcolor(...)`, `ctx.plotshape(...)`, `ctx.plotchar(...)`, `ctx.plotarrow(...)`, `ctx.plotcandle(...)`, `ctx.plotbar(...)`, `ctx.visual(kind, id, data)`, `ctx.delete(id)` | Script-owned drawings; see [Drawings and visuals](#drawings-and-visuals) |

Plot and alert rules match Python: 64 series, names of 1 to 64 characters,
finite values up to 1e15, hex colors, one point per series per bar, one event
per condition per bar, at most 2,000 events (the oldest are dropped), and no
events on provisional bars.

## Drawings and visuals

The visual methods mirror the Python worker's set one for one: same ids,
same limits, same data shapes, so the language-matrix test compares the
records directly. Every method takes an options struct (with builder methods)
and returns the object's stable id:

```rust
use joseph_script_sdk::{BoxOptions, LineOptions, MarkerPosition, ShapeOptions};

ctx.hline("entry", 105.0, &HlineOptions::default())?;
ctx.line(from_ms, low, to_ms, high, &LineOptions::default().id("a"))?;
ctx.r#box(from_ms, to_ms, low, high, &BoxOptions::default().text("zone"))?;
ctx.plotshape(&ShapeOptions::default().shape(VisualShape::Diamond).position(MarkerPosition::Above))?;
```

`box` is a Rust keyword, so the method is spelled `r#box`. Ids work like
Python's: an omitted id allocates `{kind}-{n}`, where `n` counts every object
kept so far; an explicit id replaces the object in place; `ctx.delete(id)`
removes it from either store. Persistent categories (`line`, `polyline`,
`box`, `label`, `table`, `fill`, `hline`, `linefill`) live in `visuals`
(at most 500 objects); per-bar categories (`bgcolor`, `barcolor`, `shape`,
`candle`, `bar`) live in `bar_visuals` (at most 16,000). Colors are
`#rgb`/`#rrggbb`/`#rrggbbaa`, opacity is finite within zero and one, text
truncates like Python's (300 characters for boxes and labels, 80 for shape
captions, 120 for table cells), a table holds at most 20 rows of 16 columns
and `ctx.plotarrow(0.0)` draws nothing. `ctx.plotcandle` and `ctx.plotbar`
validate the synthetic OHLC values (finite, consistent, within 1e15) and key
their objects by `{name}:{time_ms}`.

## Strategies

`StrategyContext` dereferences to `Context` and adds the broker emulator
that Python and Pine strategies run on too (`joseph-backtest`, re-exported
as `joseph_script_sdk::backtest`). Orders, fills, properties and the
Strategy Report follow [Strategies](STRATEGIES.md); this section gives the
Rust spelling.

```rust
use joseph_script_sdk::{CloseArgs, Direction, EntryArgs, ExitArgs};

fn on_bar(&mut self, ctx: &mut StrategyContext) -> Result<(), ScriptError> {
    if crossed_up && ctx.position_size() <= 0.0 {
        ctx.strategy().entry(EntryArgs::new("Long", Direction::Long))?;
        ctx.strategy().exit(ExitArgs::new("Bracket", "Long").profit(400.0).loss(200.0))?;
    } else if crossed_down {
        ctx.strategy().close(CloseArgs::new("Long"))?;
    }
    Ok(())
}
```

`ctx.strategy()` has one method per Pine `strategy.*` call, each taking the
argument struct `joseph-backtest` defines (with builder methods) and
returning `Result<(), ScriptError>`:

| Call | Pine |
| --- | --- |
| `entry(EntryArgs::new(id, Direction::Long).qty(q).limit(p).stop(p).oca(name, OcaType::Cancel).comment(c).alert_message(m).disable_alert(true).when(false))` | `strategy.entry` |
| `order(EntryArgs::new(...))` | `strategy.order` |
| `exit(ExitArgs::new(id, from_entry).profit(ticks).loss(ticks).limit(p).stop(p).trail_points(points, offset).trail_price(p, offset).qty_percent(pct).alert_message(m).alert_profit(m).alert_loss(m).alert_trailing(m).disable_alert(true).when(false))` | `strategy.exit` |
| `close(CloseArgs::new(id).alert_message(m).disable_alert(true).when(false))`, `close_all(CloseAllArgs::default().alert_message(m).disable_alert(true).when(false))` | `strategy.close`, `strategy.close_all` |
| `cancel(id)`, `cancel_all()` | `strategy.cancel`, `strategy.cancel_all` |
| `risk(RiskRule::MaxDrawdown { limit: LossLimit { value, percent } })` and the other rules | `strategy.risk.*` |
| `send(Command)` | any of the above as a value |

A call out of the SDK's bounds (an empty or long id, a quantity or price
that is not finite and above zero, …) returns an `invalid_input` error.
`ctx.broker()` returns the `Broker` for reading: `position_size()`,
`position_avg_price()`, `equity_at(close)`, `open_profit(close)`,
`net_profit`, `commission_paid`, `lots` (open trades), `trades` (closed
trades), `pending` and `fills`.

`ctx.strategy()` also exposes the Pine-named aggregate readers Python has
(see [Trade statistics](STRATEGIES.md#trade-statistics)):
`account_currency()`, `position_entry_name()`,
`default_entry_qty(price)`, `convert_to_account(value)`,
`convert_to_symbol(value)`, `win_trades()`, `loss_trades()`, `even_trades()`,
`gross_profit()`, `gross_profit_percent()`, `gross_loss()` (a positive
amount), `gross_loss_percent()`, `avg_trade()`, `avg_trade_percent()`,
`avg_winning_trade()`, `avg_winning_trade_percent()`,
`avg_losing_trade()` (a negative mean), `avg_losing_trade_percent()`,
`max_runup()`, `max_runup_percent()`, `max_drawdown()`,
`max_drawdown_percent()`, `margin_liquidation_price()` and
`max_contracts_held_all()`, `max_contracts_held_long()`,
`max_contracts_held_short()`. The average readers and
`margin_liquidation_price()` return `None` when there is no trade or no
open position.

The order calls raise order-fill alerts like the other languages: the
declaration sets the message template with
`Declaration::alert_message(template)`, the order builders carry
`alert_message`, `alert_profit`, `alert_loss`, `alert_trailing`,
`disable_alert` and `when` (see [Order alerts](STRATEGIES.md#order-alerts)),
and the run's `alerts` carry one `order fill` event per filled order.

Properties are part of the declaration, with Pine's argument names; a run's
`strategy_properties` replace them:

```rust
Declaration::new("ma_cross")
    .property("initial_capital", 10_000)
    .property("pyramiding", 2)
    .property("commission_type", "percent")
    .property("commission_value", 0.05)
```

The original calls keep working on the same broker:

| Call | Meaning |
| --- | --- |
| `ctx.entry(Side::Long, quantity)`, `ctx.entry_with(Entry::short(q).stop(s).target(t).comment(c))` | A market entry named `"long"` or `"short"`; `stop` and `target` are protective levels for live signals |
| `ctx.close(comment)` | `close_all` |
| `ctx.cancel()` | Cancels the `"long"` or `"short"` entry still waiting; returns whether there was one |
| `ctx.position_size()`, `ctx.position_stop()`, `ctx.position_target()`, `ctx.cash()`, `ctx.equity()` | The position, the open entry's protective levels, equity minus the marked position, and equity at the close |

The run returns the record the host verifies (declared properties, the tape
of order calls, the fills seen and the protective levels) in the result's
`backtest` field. The host replays it over its own bars and returns the
Strategy Report and the other strategy fields
([How the host checks a run](STRATEGIES.md#how-the-host-checks-a-run)).
Only `Strategy` gets a `StrategyContext`, so other roles cannot place
orders.

## Filters

`matches` returns `Decision::Match`, `Decision::NoMatch` or
`Decision::Unavailable(reason)`. The last one corresponds to raising
`joseph_script.Unavailable` in Python: the scanner reports the reason and
never counts the instrument as a match. A filter may also implement
`on_bar`, which replays the scan's history before `matches`.

## Built-in indicators

The SDK re-exports `joseph-indicators` as `joseph_script_sdk::indicators`.
A guest can run any of the 103 built-ins the registry holds (the 102 baseline plus Correlation) bar by bar, so Rust scripts, the
chart and Python share one implementation:

```rust
let builtin = indicators::by_id("ema").ok_or_else(|| ScriptError::failed("no ema"))?;
let mut study = builtin
    .instantiate(&[("length", Value::Int(20))], &indicators::Context::default())
    .map_err(|error| ScriptError::failed(error.to_string()))?;
// in on_bar:
let value = study.update(&ctx.bar().to_indicator_bar()).values[0];
```

`indicators::ta` has the streaming building blocks (`Sma`, `Smooth`, `Rsi`,
`Atr`, `Extreme`, ...).

## Building a guest

Guests are built with a pinned toolchain from a lockfile, without network
access:

```sh
rustup toolchain install 1.88.0 --target wasm32-unknown-unknown
cargo +1.88.0 build --release --target wasm32-unknown-unknown \
  --locked --offline --manifest-path my-script/Cargo.toml
```

`--offline` needs the dependencies in the Cargo cache or vendored
(`cargo vendor`). From Rust, `joseph_script_runner::guest_build::build_guests`
runs the same build: by default `cargo +1.88.0`, `--locked --offline`, with
`RUSTFLAGS` and similar variables removed. It returns the `.wasm` paths and
fails with actionable errors, such as a missing toolchain, a missing target
or missing offline dependencies. Use the release profile from
`crates/script-sdk/guests/Cargo.toml`: `opt-level = "s"`, LTO, one codegen
unit and `panic = "abort"`.

A guest may use any crate that compiles for `wasm32-unknown-unknown` without
host imports. Crates that need WASI, `wasm-bindgen` or JavaScript are refused
when the module loads.

## Installing a module

The Rust Market service loads every `*.wasm` file of the directory named by
`JOSEPH_SCRIPT_WASM_DIR` at start, the way the Python service loads plugin
packages. A module becomes the catalog script `plugin:wasm:<id>`, where
`<id>` is its declaration id, so it never shadows a built-in or a tenant
script. The catalog lists it with origin `plugin`, its file name as
`package`, the SDK version as `package_version` and the SHA-256 of the module
as `source_hash`; a rebuilt module is a new version, and activations pinned
to the old hash report that the installed code changed. Its source is not
published. `JOSEPH_SCRIPT_PLUGINS_DISABLED` and
`JOSEPH_SCRIPT_PLUGINS_REQUIRED` accept these ids too. A file that is not a
valid guest is skipped and reported in the catalog's `failures` with the
entry point `wasm`.

Installed modules run wherever catalog scripts run: `/run`, batches, the
batch stream, scans and strategy activations. Integer input bounds of an
integer input are listed as integers. The Python Market service does not
load Wasm modules.

## Tenant Rust source

A tenant `/v1/scripts` version may carry `language: "rust"` source
(`35c9e6ed`). Validation is compilation: the source is built into
`wasm32-unknown-unknown` by the build sandbox, the stored version takes
its shape from the module's manifest with the platform's content-hash
identity, and runs execute through the existing Wasm paths — fuel, wall
clock, memory and size bounds, no host imports — so no Docker runtime is
involved. The engine reports the sandbox as `rust_enabled` beside the
Docker runtime in the script list, and the editor grows a Rust language
branch that gates on the flag (`dfc11ee4`). Without the sandbox the
service refuses a Rust version with an actionable message instead of
compiling anything.

A deployment opts in with the `JOSEPH_SCRIPT_RUST_*` switches; with no
`JOSEPH_SCRIPT_RUST_DIR` tenant Rust scripts stay off:

| Switch | Default | Effect |
| --- | --- | --- |
| `JOSEPH_SCRIPT_RUST_DIR` | unset (off) | The build sandbox's root: its `modules`, `build` and `target` directories. |
| `JOSEPH_SCRIPT_RUST_SDK` | the repository's `joseph-script-sdk` copy | The SDK crate directory the guests depend on. |
| `JOSEPH_SCRIPT_RUST_BUILD_DIR` | `<dir>/build` | Root of the single-use build work directories. |
| `JOSEPH_SCRIPT_RUST_TOOLCHAIN` | the service's own cargo | The rustup toolchain that compiles the guests. |
| `JOSEPH_SCRIPT_RUST_TIMEOUT_S` | 300 (10–1800) | Wall-clock limit of one build; the whole cargo process tree is killed past it. |
| `JOSEPH_SCRIPT_RUST_WORKERS` | 2 (1–16) | Builds in flight. |
| `JOSEPH_SCRIPT_RUST_MEMORY_MB` | 4096 | Address-space backstop per build process (MiB, `RLIMIT_AS` on Unix; `RLIMIT_CPU` ends a runaway compile). |

The bounds: one tenant source holds at most 64 KiB, the Python service's
`ScriptInput.source` bound, refused before cargo starts; the build runs
`cargo build --release --target wasm32-unknown-unknown --locked --offline`
in a fresh single-use work directory that is removed afterwards — the
network is never touched, the machine-dependent flags are scrubbed, and
the guest depends on the script SDK alone, so a build can neither reach
another tenant's files nor change what the SDK graph compiles to; and the
build must produce a single `.wasm` within 32 MiB, the same module bound
as installed guests ([Limits](#limits)). Compiled modules are cached (at
most 64 in memory), keyed by the version's content hash.

The `--locked` resolves against a **shipped guest lockfile template**
(`crates/script-runner/src/guest_lockfile.toml`, embedded at compile
time): the guest `Cargo.toml` shape is fixed — only the tenant source
varies — so its lockfile is deterministic. Every build substitutes the
template's placeholder package name with the tenant's own and builds
against it, so resolution never selects a version: a pin crates.io
yanks can never leave a cache-only CI runner without a candidate (the
serde 1.0.229 incident), and the template's pins match the main
workspace lock — what a runner's cache holds after a workspace build —
so an offline locked build always finds its dependencies. A
`lock_template_is_fresh` guard and the sandbox's staleness error path
both name the [regeneration command](#regenerating-the-guest-lockfile-template)
when the template goes stale; a cold runner cache whose offline
resolution fails on a dependency the workspace build never reaches
skips the guard honestly with a note instead of failing the build.

The guest is a single-crate guest implementing one of the four roles the
SDK exports; the `library` kind the Python `ScriptKind` accepts is refused,
and the stored version's declaration-derived fields are overwritten from
the module on save. A script's language cannot change afterwards —
"a script's language cannot change; create a new script" is the platform's
answer (`scripts/tenant.rs`), in both directions.

### Regenerating the guest lockfile template

Maintainers only. The template pins the guest graph as of its generation.
When the `joseph-script-sdk` dependency set changes — or a pin moves, as
after a yank — the template goes stale and every locked guest build
fails; the `lock_template_is_fresh` test and the sandbox's staleness
error path both name the regeneration command:

```sh
cargo test -p joseph-script-runner --lib regenerates_the_guest_lockfile_template -- --ignored
```

Run from the repository root, with network access and a current
workspace lock. The ignored test rebuilds the fixed guest manifest in a
throwaway directory, seeds it with the workspace `Cargo.lock` so the
pins match what the main workspace build caches, converges the seed
with `cargo fetch` (a fresh `cargo generate-lockfile` would instead
float every pin to the latest compatible version), and rewrites
`crates/script-runner/src/guest_lockfile.toml` — the single source of
truth the sandbox embeds. Review the diff and commit it together with
the dependency change.

## Running a job

```rust
use joseph_script_runner::{Job, Limits, Runner};

let runner = Runner::new(Limits::default())?;
let module = runner.load(&wasm_bytes)?; // compile once per script version
let job = Job::new("my-ema", 3, source_hash, Role::Indicator)
    .with_bars(bars)
    .with_param("length", 20);
let output = runner.run(&module, &job)?; // fresh instance per job
```

A job carries the version identity: `script_id`, `version`, `source_hash`,
`role`, `language`, `sdk_version` and `abi_version`. A job without a
`language` is Python. The runner refuses Python jobs, a role, SDK or ABI that
does not match the module, and inputs that break their declaration, each
with a typed `RunError`. The output contains the result and its
`provenance`: the identity, the module's `sha256:` digest and the fuel used.
The fuel count is deterministic for the same module and job.

The host and guest exchange versioned JSON (ABI 1); the format is described
in the `joseph-script-runner` crate documentation.

## Limits

| Limit | Default | Error |
| --- | --- | --- |
| CPU | 5,000,000,000 fuel units (about one per Wasm instruction) | `FuelExhausted` |
| Wall clock | 10 s (epoch interruption, 5 ms granularity) | `Timeout` |
| Memory | 256 MiB of linear memory | `MemoryLimit` |
| Job size | 8 MB of JSON | `InputTooLarge` |
| Output size | 16 MB of JSON | `OutputLimit` |
| Module size | 32 MiB | `ModuleTooLarge` |
| Host access | none: no imports, so no WASI file system, network, clock, randomness or environment | `ForbiddenImport` |

A panic stops the job with `GuestPanic` and its message. Each job runs in a
new store and instance, so no state survives between jobs or tenants.

## Differences from Python

- Inputs are read with typed getters and checked against their declaration
  before the first bar. Python checks them only when `ctx.input` is called
  with bounds.
- `NaN` passed to `plot` is a gap, like `None`, so values from
  `joseph-indicators` (which use `NaN` for "missing") plot directly. Infinite
  values are still refused.
- Strategy orders are a separate context type instead of a run-time role
  check. The original `cancel()` works in both languages; the named-order
  form is `ctx.strategy.cancel(id)` in Python and `ctx.strategy().cancel(id)`
  in Rust.
- Drawing methods take options structs instead of keyword arguments, and
  `ctx.box` is spelled `ctx.r#box` because `box` is a Rust keyword.
- `joseph-indicators` `ema` seeds with the simple average of the first
  `length` values. The Python built-in `builtin:ema` seeds with the first
  value. Results differ during warm-up and converge afterwards.

## Examples and tests

`crates/script-sdk/guests/` is a separate workspace with one example per role — 28 crates today. The role examples: `indicator-ema`, `indicator-visuals` (one object of every visual category), `indicator-inputs` (one input of every typed kind, with UI parameters), `indicator-correlation` (the cross-symbol peer request paired with the `correlation` built-in — deliberately without a Python twin, see below), `alert-cross`, `strategy-cross` (the original entry and close calls), `strategy-orders` (the order API: a limit entry, an exit bracket with a trailing stop, declared properties), `strategy-htf` (a higher-timeframe filter through a declared request), `strategy-readers` (the Pine-named aggregate readers, plotted), `order-alerts` (the order-level alert arguments, shared with its Python and Pine twins), `filter-trend` and `limits-probe` (which breaks each limit on purpose). The remaining strategy guests cover the broker emulator's corners: fills and cancels (`strategy-calc-on-fills`, `strategy-cancel`, `strategy-close-any`, `strategy-close-fifo`), commissions (`strategy-commission-per-contract`, `strategy-commission-per-order`), netting and reversals (`strategy-netting`, `strategy-reversal`), order types and OCA groups (`strategy-order-types`), risk rules (`strategy-risk-direction`, `strategy-risk-drawdown`, `strategy-risk-halts`), sessions (`strategy-session`) and position sizing (`strategy-sizing-cash`, `strategy-sizing-fixed`, `strategy-sizing-percent`). The
integration tests in `crates/script-runner/tests/guests.rs` build these
guests and check:

- the EMA guest against `joseph_indicators::run_batch`, bit for bit;
- every limit;
- the job and module checks;
- the language matrix.

For the matrix, every guest but one has a Python twin in `crates/script-runner/tests/parity/` — 27 of the 28 — and 20 of them also have a Pine twin (`.pine`), which `joseph-pine-host` compiles and the tests check input by input against the other two languages — the matrix spans Rust, Python and Pine ([ADR 0012](../adr/0012-strategy-backtests-from-strategy-scripts.md)). The exception is `indicator-correlation`: the Python `ta` binding is single-series and cannot feed the `correlation` built-in a second symbol, so the guest is the example of the peer-symbol path, not a catalog twin (`477712ba`); the engine test runs it on the DEMO venue end to end (`crates/market-engine/tests/scripts_wasm.rs`). `generate.py` runs the twins through
the Python runner's worker (`joseph.scripts.worker.evaluate`) in process and
records the outputs in `expected.json`. The test compares the Rust outputs
with them on the same bars. After changing a twin, regenerate the file from
`joseph-market-engine`:

```sh
uv run python ../crates/script-runner/tests/parity/generate.py
```
