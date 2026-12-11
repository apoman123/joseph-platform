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
> `/v1/scripts` versions accept Python source and, with `language: "pine"`,
> [Pine Script](PINE_SCRIPTS.md), not Rust modules.

## Contents

- [Roles](#roles)
- [Minimal indicator](#minimal-indicator)
- [Declarations and inputs](#declarations-and-inputs)
- [The context](#the-context)
- [Strategies](#strategies)
- [Filters](#filters)
- [Built-in indicators](#built-in-indicators)
- [Building a guest](#building-a-guest)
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
other metrics. The manifest serializes it in the same JSON shape as
`joseph_script.declarations`, so one catalog schema and settings dialog
serve both languages.

`Input::new(default)` takes a boolean, integer, real or text default and the
same options as Python: `.title()`, `.minimum()`, `.maximum()`, `.options()`,
`.step()`, `.group()` and `.tooltip()`. Before the first bar the SDK merges
the job's params over the defaults and checks the type, bounds and options of
every declared input. A bad value fails the job with an `invalid_input`
error that names the input. Read values with `ctx.inputs().f64(name)`,
`.i64()`, `.length()` (a positive `usize`), `.bool()` and `.text()`.

Rust scripts cannot declare `REQUESTS` or `PERIODS` yet.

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

Plot and alert rules match Python: 64 series, names of 1 to 64 characters,
finite values up to 1e15, hex colors, one point per series per bar, one event
per condition per bar, at most 2,000 events (the oldest are dropped), and no
events on provisional bars. Drawings (`line`, `box`, `label`, `table`) are
Python-only for now.

## Strategies

`StrategyContext` dereferences to `Context` and adds the simulated account:

```rust
fn on_bar(&mut self, ctx: &mut StrategyContext) -> Result<(), ScriptError> {
    let close = ctx.bar().close;
    if ctx.position_size() <= 0.0 && go_long {
        ctx.entry_with(Entry::long(1.0).stop(close * 0.98).comment("breakout"))?;
    } else if ctx.position_size() > 0.0 && exit {
        ctx.close("exit")?;
    }
    Ok(())
}
```

| Call | Meaning |
| --- | --- |
| `ctx.entry(Side::Long, quantity)`, `ctx.entry_with(Entry::short(q).stop(s).target(t).comment(c))` | Entry intent for the next bar's open |
| `ctx.close(comment)` | Exit intent for the next bar's open |
| `ctx.cancel()` | Withdraws this bar's intent; the order is reported `cancelled` |
| `ctx.position_size()`, `ctx.position_stop()`, `ctx.position_target()`, `ctx.cash()`, `ctx.equity()` | Simulated account |

The simulator follows the [Strategies](STRATEGIES.md) rules exactly. Intents
fill at the next open with slippage and commission. A newer intent on the
same bar replaces the older one, and the account rejects an intent it cannot
pay for. Results carry `orders`, `fills`, `equity_curve` and `metrics` in the
Python runner's shape. Only `Strategy` gets a `StrategyContext`, so other
roles cannot queue orders.

## Filters

`matches` returns `Decision::Match`, `Decision::NoMatch` or
`Decision::Unavailable(reason)`. The last one corresponds to raising
`joseph_script.Unavailable` in Python: the scanner reports the reason and
never counts the instrument as a match. A filter may also implement
`on_bar`, which replays the scan's history before `matches`.

## Built-in indicators

The SDK re-exports `joseph-indicators` as `joseph_script_sdk::indicators`.
A guest can run any of the 102 built-ins bar by bar, so Rust scripts, the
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
- Strategy intents are a separate context type instead of a run-time role
  check, and `cancel()` exists only in Rust.
- `joseph-indicators` `ema` seeds with the simple average of the first
  `length` values. The Python built-in `builtin:ema` seeds with the first
  value. Results differ during warm-up and converge afterwards.

## Examples and tests

`crates/script-sdk/guests/` is a separate workspace with one example per
role: `indicator-ema`, `alert-cross`, `strategy-cross` and `filter-trend`.
It also has `limits-probe`, which breaks each limit on purpose. The
integration tests in `crates/script-runner/tests/guests.rs` build these
guests and check:

- the EMA guest against `joseph_indicators::run_batch`, bit for bit;
- every limit;
- the job and module checks;
- the language matrix.

For the matrix, each guest has a Python twin in
`crates/script-runner/tests/parity/`. `generate.py` runs the twins through
the Python runner's worker (`joseph.scripts.worker.evaluate`) in process and
records the outputs in `expected.json`. The test compares the Rust outputs
with them on the same bars. After changing a twin, regenerate the file from
`joseph-market-engine`:

```sh
uv run python ../crates/script-runner/tests/parity/generate.py
```
