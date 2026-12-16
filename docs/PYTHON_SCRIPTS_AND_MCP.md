# Python scripts, chart studies, heatmaps, and MCP

The market engine starts an authenticated Streamable HTTP MCP endpoint at
`/mcp` during its normal application lifespan. The terminal includes **Python
editor** and **MCP** bottom-panel tabs. Use the command palette to find them.

## Enable Python execution

Source authoring, validation, immutable versions, and the MCP endpoint are
available without Docker. To execute Python, build the trusted runner and enable
it in the market engine environment:

```sh
make script-runner
export JOSEPH_SCRIPT_RUNTIME=docker
make dev-market
```

`JOSEPH_SCRIPT_RUNNER_IMAGE` defaults to `joseph-python-runner:1`.
`JOSEPH_SCRIPT_TIMEOUT_S` defaults to 10 seconds and is bounded to 1–30 seconds.
`JOSEPH_SCRIPT_WORKERS` defaults to two and accepts 1–16 parallel workers.
`JOSEPH_SCRIPT_PROCESSES` (default: CPU count, at most four; 0–32) sets the
processes that evaluate complete built-in and plugin runs in parallel.
These settings can also be placed in the selected `JOSEPH_MARKET_ENV_FILE`.
No additional market-data API keys are needed for scripts. They use the existing
CCXT, Alpaca, Fugle, and Treasury/FRED configuration described in the README.

For a containerized market engine, build the runner on the same Docker daemon
by setting `JOSEPH_SCRIPT_RUNTIME=docker` in `deploy/.env` and running
`make compose-up`. This target builds the configured runner image, adds
`deploy/docker-compose.scripts.yml`, and detects the socket's numeric group.
An explicit `DOCKER_GID` overrides that detection. Direct Docker Compose
commands must add the overlay and set `DOCKER_GID` themselves.
`JOSEPH_DOCKER_SOCKET` can select a
dedicated daemon socket. The market service's Docker access is privileged; use a
dedicated/rootless daemon for untrusted authors. User containers receive no
socket, host directories, credentials, or external network access. They run as
UID 65534 with a read-only filesystem, a private 16 MiB temporary filesystem,
256 MiB memory, one CPU, 32 processes, and bounded output. Containers are removed
after success, failure, timeout, or cancellation. The image provides Python
3.12's standard library, `joseph_script` and `joseph_backtest` (the broker
emulator strategies trade on, built from `crates/backtest-py`); third-party
packages are not installed by user source. `make script-runner` builds it
from the repository root (`docker build -f
joseph-market-engine/script-runner/Dockerfile -t joseph-python-runner:1 .`),
compiling the broker in a throw-away Rust stage, so the image itself has no
compiler. A runner image built before the broker existed can't run
strategies: the engine refuses their results until the image is rebuilt.

What a script prints goes to a bounded console (200 lines, 16 KiB) returned
with the run, and a failed run reports diagnostics at the line of the script
that failed (see [the scripting guide](scripting/README.md#testing-a-script)).
Rebuild the runner (`make script-runner`) after upgrading the market engine
to get them: an older image still runs scripts, without console or
located run errors. The engine asks the runner for the console, so an older
engine keeps working with a newer image.

## Parallel runs, caching, and incremental indicators

The market engine prestarts `JOSEPH_SCRIPT_WORKERS` idle Docker workers.
Studies in one batch execute concurrently within that global bound. Each
worker handles exactly one request, then its container and descendants are
removed and a replacement starts in the background. This avoids sharing
processes, module state or temporary files between scripts or tenants.
Each worker retains the resource limits above; increasing the worker count
also increases the deployment's possible aggregate CPU and memory use.

Imported-script results have a process-local, tenant-scoped LRU cache capped
at 512 entries and 64 MB. Keys include the immutable script/dependency source,
version, inputs, instrument, resolution, simulation settings, main bars,
requested auxiliary bars and calendar bounds. Concurrent identical requests
share one computation; cancelling one waiter does not cancel another's work.
Worker failures are not cached. A restart clears these caches.

Charts use `POST /v1/scripts/run-batch/stream` and display each result as soon
as its worker finishes. The authenticated response is NDJSON: each record
has an original zero-based `index` and an independent `entry` result/error.
Records arrive in completion order. The existing `/run-batch` endpoint
continues returning the whole result array in request order.

Indicators can explicitly enable incremental execution:

```python
class Average(Indicator):
    """Plots a moving average using only the history available at each bar."""

    INCREMENTAL = True

    def on_bar(self, ctx):
        """Appends the average for the current bar."""
        ctx.plot("Average", ctx.sma(length=20))
```

Use this only for deterministic, causal indicators whose mutable state lives
in instance attributes or `ctx.state` and can be pickled. Historical outputs
must not depend on module globals, randomness, wall time, `ctx.is_last`, or
`ctx.total_bars`. Other indicators, strategies, filters and alerts keep their
fresh full-run behavior.

For opted-in indicators, the sandbox snapshots state immediately before the
last bar. Subsequent requests restore that opaque checkpoint in a fresh
sandbox and replay the last bar plus new bars, so an open candle can change
without double-counting state. The host verifies the entire retained prefix,
closed auxiliary data and calendar bounds first. Revised or shifted history,
changed versions/inputs/dependencies, unsupported state or an evicted
checkpoint triggers a full run. Checkpoints are capped at 32 entries and
32 MB, and the host never unpickles user state. Full input remains bounded
to eight MB, individual snapshots to four MB before compression, and output
to sixteen MB.

Built-in and installed plugin indicators run in the market-engine process
and use the same mechanism with `INCREMENTAL = True`: their snapshots are
raw in-memory pickles of trusted catalog code, capped at 256 entries and
192 MB, and never leave the process. Sandbox snapshots stay text that only
a sandbox decodes. Every built-in indicator opts in. A live chart refresh
whose history is unchanged therefore replays only the provisional bar and
any newly closed bars.

Live indicator runs (provisional bar, no explicit `from_ms`/`to_ms`) keep
their first bar while new bars arrive, so earlier history stays a prefix of
the next run. The engine fetches up to 250 bars more than `limit` and
evaluates from the bar the previous refresh started at. The window holds at
least `limit` bars, or at least 4,750 when `limit` is close to the
5,000-bar market limit. It grows by one bar per new bar and moves, with one
complete run, once per 250 new bars. `bars_count` can therefore exceed
`limit`.

Complete runs of built-in and plugin scripts use `JOSEPH_SCRIPT_PROCESSES`
spawned worker processes, so the studies of a newly opened chart evaluate
in parallel instead of sharing one interpreter lock. The workers start with
the engine and preload the catalog modules. Resumed runs replay a few bars
and stay on threads. Classes that a fresh interpreter cannot import by
module and name also stay on threads.

Batch entries carry an `etag` naming their result. A client that still
holds a study's result sends it as `base_etag` on that study's run. The
entry then may carry a `patch` against that result instead of `result`:
`{}` for unchanged, otherwise nodes `{"$v": value}` (replace),
`{"$o": {key: node}, "$d": [key]}` (object) or
`{"$l": length, "$p": {"index": node}}` (list). Values compare as JSON:
`true` differs from `1` and `1` from `1.0` (floats compare by value), so a
patch never leaves an old type behind, and `$d` lists keys in sorted order.
The engine remembers the last results it sent per tenant (128 MB, 2,048
results) and sends the whole result when the base is unknown or a patch
would be at least half its size.
`PythonClient.runBatch` sends etags and applies patches itself, so callers
always receive whole results; a live refresh then transfers kilobytes
instead of megabytes.

The instrument metadata's read time (`instrument.as_of_ms`) is not part of
any cache key, because it changes on every request; scripts still receive it.

## Five independent script classes

Step-by-step development guides with worked examples:
[script development guides](scripting/README.md) for
[indicators](scripting/INDICATORS.md), [strategies](scripting/STRATEGIES.md),
[alerts](scripting/ALERTS.md), [filters](scripting/FILTERS.md) and
[plugin packages](scripting/PLUGIN_PACKAGES.md).

Every source file declares exactly one concrete class that inherits its role's
abstract base from `joseph_script`. A function-only declaration is rejected.

| Kind | Required override | Behavior |
| --- | --- | --- |
| Indicator | `Indicator.on_bar(self, ctx)` | Plots and drawings on the price chart or a separate pane. |
| Strategy | `Strategy.on_bar(self, ctx)` | Visual studies plus simulated entries/exits and performance. |
| Library | `Library.exports(self)` | Returns a nonempty mapping of public names to reusable objects. |
| Filter | `Filter.matches(self, ctx)` | Returns a boolean for each instrument in a selected market. |
| Alert | `Alert.on_bar(self, ctx)` | Publishes custom conditions through `ctx.alert` or `ctx.alertcondition`. |

```python
from joseph_script import Indicator


class Average(Indicator):
    """Plots an average using a user-selected lookback."""

    def on_bar(self, ctx):
        """Publishes one average value on the visible source bar."""
        length = int(ctx.input("length", 20, minimum=1, maximum=500))
        ctx.plot("Average", ctx.sma(length=length), color="#5cb8e6")
```

The editor creates working templates for all five kinds. Validate checks Python
syntax, inheritance, overrides, and owned library pins **without executing
source on the API host**. Save creates immutable versions. An update requires
`expected_version`; stale edits return 409. Archiving hides the catalog head but
retains pinned versions and dependent libraries. A source's kind cannot change;
create another script for a different role.

A library's `exports()` can return functions, classes, and constants. Declare an
alias in the importing version's **Pinned libraries** field:

```json
{"math": {"script_id": "my-math", "version": 1}}
```

Then use `from libraries.math import mean` or `from libraries import math`.
Imports resolve only to the current tenant's exact immutable library versions.
Cycles, role mismatches, graphs deeper than 16, and excessive source graphs are
rejected. Each filter candidate gets fresh script and library instances.

## Indicator API and legend

This is a Python API, not a Pine Script interpreter or a drop-in implementation
of every Pine built-in function. Pine Script itself is a separate script
language: see [Pine scripts](scripting/PINE_SCRIPTS.md). Python and reusable libraries supply the
calculation language. The visual categories from TradingView's indicator model
are available through the following context operations:

- `bar`, `history`, `series`, `sma`, `instrument`, `instrument_id`, `timeframe`,
  `inputs`, `input`, `state`, `bar_index`, `is_first`, `is_last`, `is_confirmed`.
- `plot`: line, step, area, histogram, columns, circles, crosses; colors, widths,
  gaps (`None`), and bar offsets. Up to 64 named plots per script.
- `hline`, `fill`, `line`, `linefill`, `polyline`, `box`, `label`, `delete`.
  Reuse the returned object ID to update a drawing. Up to 500 persistent objects.
- `plotshape`, `plotchar`, `plotarrow`, `plotcandle`, `plotbar`, `barcolor`,
  `bgcolor`, and fixed-position `table`. Per-bar visuals have a separate bound.
- `request(alias, field="close", intrabars=False)` for declared additional
  symbols/timeframes. Only source bars closed by the visible bar are exposed.
- `intrabars(alias)`, `closed_bar(alias)`, `period(tf)`, `optional_series(field)`
  and `plot(..., display="data_window")`; see
  [context extensions](#context-extensions-for-indicators).
- `alert` and `alertcondition` for preview events or explicitly enabled jobs.

**Other timeframes / symbols** declares up to four aliases before execution:

```json
{"daily": {"tf": "1d", "limit": 500}, "other": {"instrument_id": "nasdaq:stock:MSFT", "tf": "1h", "limit": 500}}
```

Built-in, plugin and owned indicators are one study system: every chart keeps
its studies (`ChartState.studies`: script id, pinned version for owned scripts,
inputs, plot colors, visibility) in the workspace. The indicator picker lists
**Built-ins**, **Plugins** and **My scripts** (owned indicator, strategy, and
alert sources; libraries and filters remain in the editor), and studies can be
saved in **My collection**. A chart's visible studies run in batches
(`POST /v1/scripts/run-batch`) over the bars the chart has loaded (500 through
5,000), after the chart's own candles have arrived.
Indicators refresh provisional values every five seconds with fresh replayed
state; strategies and alerts use closed bars. A provisional bar cannot emit an
alert, except in a live alert job, which runs alert and indicator scripts with
the forming bar ([frequencies](scripting/ALERTS.md#frequencies)). Data
availability and missing-history errors remain visible.

Each active indicator has a top-left legend:

| Control | Action |
| --- | --- |
| Name | Identifies the study; managed studies show the pinned version. |
| Gear | Opens per-chart settings generated from the declared `INPUTS` (groups, bounds, options, `Style` colors) plus plot colors. |
| `{}` | Opens owned source in the Python editor, or read-only public built-in source. Protected external source is unavailable. |
| Eye | Hides or shows the study while retaining its settings and legend row. |
| Cross | Removes the study and clears its chart settings. Re-adding starts from defaults. |

These behaviors follow TradingView's [indicator customization](https://www.tradingview.com/support/solutions/43000506677-how-do-i-remove-or-customize-an-indicator/),
[indicator settings](https://www.tradingview.com/support/solutions/43000480333-how-to-adjust-the-indicator-settings/),
and [source availability](https://uk.tradingview.com/pine-script-docs/primer/first-steps/).
The API's categories follow its [visuals overview](https://www.tradingview.com/pine-script-docs/visuals/overview/).

### Context extensions for indicators

The built-in indicators use these additions; tenant and plugin scripts can use
them too.

- **Intrabar requests.** `Request(tf, intrabars=True, limit=...)` (up to 5,000
  bars) reads the lower-timeframe bars inside the chart bars with
  `ctx.intrabars(alias)` (closed intrabars that start in the current bar and
  end by its close; a cursor makes a whole run read each intrabar once).
  `tf="auto"` picks 1s on seconds charts, 1m intraday, 5m on daily and 1h on
  weekly and monthly charts (none on 1s and 1m charts); `tf_input` names an
  input whose value, unless `"auto"`, replaces `tf`. The host fetches
  intrabars only for the newest chart bars that need them: from the run's
  `window_from_ms` (the chart's visible window) when given, skipping bars
  that already carry the optional field named by `unless` (for example
  `taker_buy_volume`) while the boolean input `unless_input` is true.
- **Latest closed bar.** `ctx.closed_bar(alias)` returns the newest bar of a
  declared series that has closed by the current bar's close, or `None`.
  For an ordinary request `tf="auto"` (through `tf_input`) is the next
  calendar period above the chart: the day below daily charts, the week
  below weekly and the month below monthly charts.
- **Calendar periods.** `PERIODS = ("1d", "1w", "1M")` on the class makes the
  host compute each bar's period on the instrument's session calendar;
  `ctx.period("1d")` returns `(start_ms, next_start_ms)` (UTC days, ISO weeks
  and months on 24x7 markets; sessions, their weeks and months on exchanges).
- **Data-window values.** `ctx.plot(name, value, display="data_window")` lists
  a value in the legend's data window without drawing it.
- **Runs** read up to 5,000 bars (`limit`, the newest of the window; an
  anchor further back is reported as outside the loaded bars), with
  `from_ms`/`to_ms` bounds and `include_open` for a provisional last bar (indicators only; in a batch,
  each strategy study fails in its own entry and the indicators still run).
  `POST /v1/scripts/run-batch` (`ScriptBatchRun`: the run fields plus `runs`,
  one through sixteen `{script_id, version?, inputs}` entries) runs several
  studies over one fetch of the chart candles and answers `ScriptBatchResult`,
  one `{script_id, result, error}` entry per study; one study's failure does
  not fail the others. Built-in and plugin classes run in process with a
  result cache keyed by exact input.

`GET /v1/scripts/catalog?kind=indicator` lists the built-in and plugin
indicators with their declared inputs and requests;
`GET /v1/scripts/catalog/{id}` adds the public source of a built-in.

## Strategy simulations

Strategy scripts come in three formats — Python (`joseph_script.Strategy`),
Pine (`strategy()` with `language: "pine"`) and Rust (`joseph-script-sdk`) —
and all fill orders on the same broker emulator (ADR 0010 predates the Pine
and Rust formats; see [scripting/STRATEGIES.md](scripting/STRATEGIES.md)).

`ctx.entry("long" | "short", quantity=1, stop=None, target=None, comment="")`
and `ctx.close(comment="")` queue an order; a later call on the same bar
replaces it. A stop must lie below the current close for a long entry and above
it for a short entry, a target on the other side; a wrong side raises
`ValueError`. Orders fill under the broker emulator's TradingView rules
(see [scripting/STRATEGIES.md — How orders
fill](scripting/STRATEGIES.md#how-orders-fill)): market orders at the next
bar's open (or the same close with `process_orders_on_close`); limit, stop
and bracket orders along each bar's price path — with the selected adverse
slippage and commission. While a position is
open, `ctx.position_stop` and `ctx.position_target` hold the levels of the
entry that opened it; the simulator never exits on them by itself, so a
strategy closes the position when a bar trades through them (the built-ins
close at the next open). Arrows point to the fill bar; exits and reversals have
their own labels. Positions exceeding the simulated equity limit are rejected.

A strategy run returns, besides plots and the equity curve:

- `fills`: broker fills with their `effect` (`entry`, `exit` or `reversal`);
- `orders`: the orders still waiting after the last bar (status is always
  `pending`), with their bar, action, quantity, `reference` (the bar close),
  stop, target and comment;
- `trades`: round trips the host rebuilds from the fills (direction, entry and
  exit bars and prices, fees, profit and return; the last one stays open while
  the position is);
- `position_size` after the last bar, and metrics including `fees`,
  `trade_count`, `win_rate_pct`, `unfilled_intents`, `initial_equity`,
  `final_equity`, `return_pct` and `fill_count`. An entry the account cannot
  pay the margin for is not opened (the `rejected_orders` metric is gone);
  `net_profit` and the max-drawdown field come from the Strategy Report.

`POST /v1/scripts/{id}/run` is the backtest: it accepts tenant slugs and the
catalog ids `builtin:<id>` and `plugin:<entry point>:<id>`
(`GET /v1/scripts/catalog?kind=strategy` lists them). The built-in strategies
are `builtin:ema-trend-long`, `builtin:rsi-reversion-short` and
`builtin:pivot-bounce-long`; their source is public and can be copied into an
owned script.

A run can keep itself in the tenant's backtest history with `persist: true`
(strategies only — an indicator or filter that asks for it is refused with
422; the service needs a database); the answer then carries the `run_id` it
was kept under. The same flag on `POST /v1/scripts/run-batch` keeps every
strategy study of the batch, each under its own `run_id` — this is how the
terminal's parameter sweep stores its grid. Read the history back with
`GET /v1/backtests` (the tenant's runs, newest first, with their Summary),
`GET /v1/backtests/{run_id}` (the row plus its settings, inputs and Strategy
Report) and `DELETE /v1/backtests/{run_id}` (204; reading it again is a
404). Runs stay within their tenant.

### Strategy activations

`POST /v1/strategy-activations` evaluates a strategy live on closed bars:
`script_id` (and `version` for tenant scripts, the latest when omitted),
one to twenty `instrument_ids`, `tf`, `inputs`, `mode` (`ALERT_ONLY`, `PAPER`
or `SHADOW`; `AUTO_LIVE` returns 409 `TRADE_MODE_DISABLED`), notification
`channels` (default `UI`) and `history_bars` (50–2000 inclusive, the
warm-up). Activations
persist across restarts; `POST .../{id}/pause`, `.../resume` and `DELETE` manage
them, and `GET` shows the last evaluation and errors per instrument.

Passes start every `JOSEPH_STRATEGY_INTERVAL_S` seconds, however long a pass
takes (a pass longer than the interval skips the missed starts), and re-run
each active activation; one activation's failure never stops the others. An
order queued on the newest closed bar becomes a signal: an entry that opens
or reverses the position is `ENTRY_CONFIRMED` with direction, planned entry
(the bar close), stop, target and reward/risk (rounded half-even to two
decimals; none when the stop equals the entry); a close, or the closing half
of a reversal, is `POSITION_EXITED`. Deduplication includes tenant,
activation, source hash, instrument, bar and kind. Each instrument's
checkpoint starts at activation or resume time, so history never fires, and a
bar that closed more than twice the timeframe (at least two minutes) ago is
skipped: the checkpoint moves past it and the instrument's `last_error` says
so until the next bar is evaluated. A pass stores an activation's new
signals, their deliveries and its checkpoints in one transaction, and only
while the activation is unchanged: a pause, resume, change or delete during
the pass discards it, so a crash or a concurrent change never loses or
duplicates a signal. Signals use the normal routing: the UI and selected subscriptions, and
for `PAPER` and `SHADOW` the execution engine, whose deployments bind the
activation's `strategy_version_id` (`<script_id>:v<version>`, or
`<catalog id>:v<12 hash digits>` for built-in and plugin classes). A built-in or
plugin whose installed code changed reports an error until a new activation
adopts it; a plugin's code identity covers every Python file of its
distribution, so a code change is noticed without a version bump. Tenant
strategies need the isolated runtime.

These conventions follow TradingView's [strategy execution model](https://www.tradingview.com/pine-script-docs/concepts/strategies/).
This simulator does not submit broker orders. Existing live trading remains in
the account, preview, deployment, and consent workflow, with all previously
supported exchanges and brokers retained.

## Market filters and Python alerts

Every default filter and alert condition is a built-in script: one class
inheriting `joseph_script.Filter` (`matches(self, ctx) -> bool`) or
`joseph_script.Alert` (`on_bar(self, ctx)` publishing through `ctx.alert` or
`ctx.alertcondition`), listed by `GET /v1/scripts/catalog?kind=filter|alert` as
`builtin:<id>`. Built-ins (and installed plugins) run in process, so scans and
alerts on them need no Docker runtime; owned scripts still run only in the
isolated runner. The public source of a built-in can be copied into the editor
and saved as an owned script. Input overrides must have the JSON type of the
declared default (boolean, number, text, list or object). At most four scans
run at once; the count is per process and needs no storage, because a
restart fails every scan that was still pending or running.

Built-in filters (inputs in parentheses; *operator* is `above`, `below` or
`between` with `value` and `value2`):

| Id | Reads | Inputs |
| --- | --- | --- |
| `liquidity-qualification` | snapshot, order book, open interest, funding | max data age (s), reject high funding risk |
| `price` | latest trade, else mark | operator, value, value2 |
| `change` | rolling 24h change % | operator, value, value2 |
| `volume` | rolling 24h / session base volume | operator, value, value2 |
| `turnover` | rolling 24h / session quote turnover | operator, value, value2 |
| `relative-volume` | latest bar volume / mean of the preceding bars | length, operator, value, value2 |
| `gap` | latest bar open vs previous close, % | operator, value, value2 |
| `price-vs-ma` | latest price vs SMA/EMA of closes | average type, length, above/below |
| `rsi-range` | Wilder RSI of closes | length, operator, value, value2 |
| `new-high-low` | latest bar sets the N-bar high or low | length, extreme (high or low) |

**Liquidity qualification** applies strict gates per asset class (a value equal
to a threshold fails): crypto and RWA perpetuals need 24h turnover above USD 50M,
equity perpetuals above USD 30M, both open interest above USD 10M, turnover/OI
above 0.20, spread below 0.10 % and USD 50K worst-side book-walk slippage below
0.25 %; US stocks/ETFs need session turnover above USD 20M (bond ETFs USD 10M);
TWSE and TPEx listings above TWD 300M (bond ETFs TWD 100M) with spread below
0.60 % and TWD 1.5M slippage below 1.00 %. Listed securities have no funding or
open-interest gates. High-risk funding (|8h| ≥ 0.30 %) excludes a perpetual
unless the input is turned off. Rate series never match; on Binance only
USDT-quoted contracts are eligible. A failed gate excludes; otherwise a missing
or stale input (older than the max data age) makes the instrument unavailable.

A filter that lacks data raises `joseph_script.Unavailable`; the scan lists the
instrument under `unavailable` with the reason, never as a match. A filter can
declare `METRICS = ("order_book", "open_interest", "funding")` (or a scan can
request `metrics`) to receive `ctx.snapshot["order_book"]` (100 levels per
side) and the open interest and funding of derivatives when the bulk snapshot
lacks them. `ctx.snapshot["evaluated_at_ms"]` is the evaluation time.

A scan selects a configured venue and market type, an optional search, a
maximum symbol count (1–10,000), optional closed history (0–500 bars) on one
resolution, and up to eleven filters combined with AND: `POST
/v1/script-scans` with `conditions: [{script_id, version?, inputs}]`, or `POST
/v1/scripts/{id}/scan` for a path filter plus optional further conditions.
`order_by: "turnover"` loads every quote first and scans the most active
instruments first, so `max_symbols` keeps them. An instrument is excluded as
soon as one filter returns False; a filter failure is listed under `errors`.
Every filter is pinned at submission (`conditions` with version and source hash;
catalog filters have version 0). Submission returns 202 immediately; progress,
matches (with their snapshot), unavailable instruments, errors, cancellation and
the total eligible universe are available under `/v1/script-scans/{job_id}`.
Scans evaluate 25 instruments per batch with bounded data requests. Interrupted
scans retain partial results and show a restart error rather than silently
resuming different data.

Built-in alert conditions (event names in parentheses):

| Id | Fires on a closed bar when | Inputs |
| --- | --- | --- |
| `price-cross` | the close crosses a level (`crossing-up`, `crossing-down`) | level, crossing / up / down |
| `channel` | the close enters, exits, closes inside or outside a band (`entering-channel`, …) | upper, lower, condition |
| `ma-cross` | a fast average crosses a slow one (`ma-cross-up`, `ma-cross-down`) | fast, slow, EMA/SMA, crossing / up / down |
| `rsi-level` | RSI rises above overbought or falls below oversold (`rsi-overbought`, `rsi-oversold`) | length, overbought, oversold, condition |
| `volume-spike` | volume exceeds a multiple of the preceding mean (`volume-spike`) | length, multiple |
| `percent-change` | the close moves by at least a % over N bars (`move-up`, `move-down`) | bars, threshold %, direction |
| `breakout` | the high/low breaks the preceding N bars (`new-high`, `new-low`) | bars, high / low / either |

`ctx.alert(message, name="alert", severity="INFO")` records a condition.
Preview runs **do not send notifications**. An alert job pins its condition
script (owned version, or version 0 plus the installed source hash of a
built-in or plugin), symbol, timeframe, inputs, history and selected owned
notification destinations: create it in the terminal's **Alert manager** or
with `POST /v1/script-alerts`; owned scripts also offer **Enable new live
alert** in the editor. Inputs of catalog scripts are checked against their
declarations. A job's `frequency` is TradingView's: once per bar close (the
default) polls every ten seconds and delivers only future confirmed bars;
only once, once per bar and every time (at most once a second) are evaluated
on the live stream. A job can also be a quick price alert (`"condition":
"price"`), fire on one plot, alert condition or `alert()` call of its study
(`study`), expire (`expires_ms`) and carry a message with `{{ticker}}`,
`{{close}}` and other placeholders; see [Developing alerts](scripting/ALERTS.md)
for the fields, the states (active, triggered, expired) and what live
evaluation costs. Deliveries go through the durable outbox. The checkpoint is based on the exact evaluated
window, not a later quote request. Deduplication includes tenant, job,
version (or source hash), condition name, and bar. If an installed built-in's
source changes, its jobs report the change and stop until saved again. UI/browser
delivery is implicit; Telegram, WhatsApp, Web Push, and other selected
destinations retain their existing enabled, strategy, signal-kind, severity, and
quiet-hours filters. Select **Alerts (built-in and Python)** in destination
filters. Their canonical kind is `CUSTOM_ALERT`, direction is `NONE`, mode is
always `ALERT_ONLY` and `condition` names the matched condition; they never
enter execution forwarding. These three kinds are the whole signal contract. The **Alert log**
filter of the Alerts panel lists them.

Run one market-engine worker per database for scan ownership and scheduling.
Jobs survive restart. Disabling/deleting stops future evaluation. Replacing or
re-enabling a configuration resets its future-bar checkpoint and its firing
state; it does not replay historical notifications. Choose enough history for the condition and expected
outages. Evaluation diagnostics are visible in the Alert manager and editor.

In DEMO mode the screener and alert manager evaluate TypeScript mirrors of the
built-in filters and alerts on the synthetic DEMO instruments; results are DEMO
data and owned scripts need a connected market engine.

## Heatmaps

The plus button opens **New tab**, with **Candlestick chart** and **Heatmap**
choices. Stock, ETF and crypto heatmaps, their data sources, caching and the
options that free sources cannot supply are described in
[Heatmaps](HEATMAPS.md). MCP clients read them with `market_get_heatmap` and
`market_get_heatmap_catalog`.

## Screener

Screens measure a watchlist, a preset list or a venue with fixed price,
change, volume and performance columns, up to 15 indicator or script value
columns and filters on any of them; see [Screener](SCREENER.md). MCP
clients describe a script with `market_get_screener_outputs`, start a
screen with `market_post_screens`, poll `market_get_screens_job_id`, and
cancel or retry it; `market_*_screener_setups*` keep named setups.

## MCP connection and capability coverage

Open **MCP**, create a named connection, and configure the client with the shown
endpoint and its one-time bearer token. Read permission is the default. Write
and trading permissions are separate explicit choices; revoke connections in the
same panel. Ordinary API/service tokens are refused by `/mcp`. MCP credentials
are audience-bound, expire, and resolve to the original configured user on the
server; they are never passed upstream as API credentials.

Set `JOSEPH_MCP_PUBLIC_URL` to the canonical externally reachable URL, including
`/mcp`. The default is `http://localhost:8000/mcp`. Restrict CORS/Origins to the
terminal's real origin. Use HTTPS outside local development. Signing material
persists privately in the market database. Optionally set a secret of at least 32 bytes in
`JOSEPH_MCP_SIGNING_KEY` or its `_FILE` variant and retain it across replicas.
Manual bearer grants are supported; this project does not implement an OAuth
login/authorization server. Clients requiring an OAuth browser flow must use
manual bearer configuration or the stdio option below.

The official Python SDK is locked to **2.3.0**, targeting MCP **2026-07-28** with
SDK-supported legacy negotiation. Tools have stable names, strict argument
schemas, output schemas, permission checks, and side-effect annotations. The
catalog derives every user `/v1/` HTTP operation from both engines' OpenAPI:
market/history/feed health, the curated global overview and Bitcoin pulse, the
script catalog and study runs, the backtest run history, classic-strategy
compare and walk-forward validation, licensed news and sentiment, US options
chains and extended-hours quotes, Python sources/versions, filters/alerts,
strategy activations/signals, notification subscriptions,
accounts/orders/positions/fills/risk/deployments/consents. Internal service-token
routes and MCP credential bootstrap are deliberately excluded. The catalog
currently derives 104 tools (78 market, 26 execution); the full capability map,
the use-case tables and the TradingView-MCP parity audit live in [MCP
capabilities](MCP_CAPABILITIES.md), and agents get the intent-to-tool recipes
in the [MCP agent guide](agent/MCP_AGENT_GUIDE.md).

Use an official SDK client for the current HTTP transport: it supplies the
2026 revision's per-request protocol/capability envelope and matching
`Mcp-Method` and `Mcp-Name` routing headers. A hand-written JSON-RPC POST that
only sets `Mcp-Protocol-Version` is incomplete for this revision. Legacy
2025-11-25 clients remain covered by compatibility tests.

Resources provide `joseph://capabilities` and `joseph://scripts/sdk`; prompts
provide `analyze_market` and `review_script`. Returned source/market text is data,
not trusted agent instructions. Trading tools retain existing preview,
confirmation, account, risk, and live-consent enforcement. Mutations are never
retried automatically after a timeout or disconnect.

To control charts, enable **MCP browser control for this window**. The agent can
list owned sessions and inspect their registered commands, workspace, drawing
tools/documents, themes, replay state, templates, and feed provenance, plus each
chart's visible range and bar count (`viewports`), the open workspace tabs
(`open_workspaces`), and the current values of the visible studies
(`study_values`). Explicit operations cover commands, validated workspace
replacement/import, drawing create/update/delete/select/undo/redo, replay,
viewport range set and scroll-to-date, paper trades at the replay cursor,
theme, template save/apply/delete, workspace export, and PNG screenshots. The
full state schema and operation reference are in [MCP
capabilities](MCP_CAPABILITIES.md#terminal-browser-control). Chart tabs, layout,
instruments, timeframes, indicators/settings and feature panels are
represented by workspace data and registered commands. Arbitrary JavaScript is
refused. Clipboard,
pop-outs, native permission dialogs, and similar browser gestures require direct
user interaction. Turning control off disconnects that window; backend tools
remain governed by their grants. Browser sessions are scoped to both user and
tenant and are not restored automatically after server restart.

For clients using stdio, both engines must be running:

```sh
cd joseph-market-engine
export JOSEPH_MCP_USER_TOKEN='<existing ordinary user API token>'
uv run python -m joseph.mcp
```

The stdio adapter uses server-selected localhost backend URLs by default;
`--market-url` and `--execution-url` select fixed origins at process launch.
It defaults to read-only. Add `--allow-write`, then `--allow-trading` only when
those capabilities are intended. Stdout is reserved for protocol messages;
diagnostics go to stderr. See the [stable specification](https://modelcontextprotocol.io/specification/2026-07-28)
and [official SDK](https://py.sdk.modelcontextprotocol.io/).

## Validation

CI builds the actual isolated runner and tests all five roles, immutable imports,
next-bar fills, filter progress, alert checkpoints/deduplication, tenant
isolation, network/filesystem/credential isolation, and process timeouts. The
terminal tests cover legends, heatmap layout, and browser-control validation.
Full-stack Playwright tests run the terminal against both engines; Docker-backed
script tests are enabled with `JOSEPH_SCRIPT_TESTS=1`.
