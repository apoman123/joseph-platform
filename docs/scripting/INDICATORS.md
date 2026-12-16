# Developing indicators

An indicator is a `joseph_script.Indicator` subclass. It reads closed bars and
draws on the chart: plots, levels, fills, markers and drawings. It cannot
place orders. Read the [overview](README.md) first for declarations, inputs
and the full `ctx` reference.

## Contents

- [Minimal indicator](#minimal-indicator)
- [Price pane or separate pane](#price-pane-or-separate-pane)
- [Keeping state between bars](#keeping-state-between-bars)
- [Bands and fills](#bands-and-fills)
- [Levels and drawings](#levels-and-drawings)
- [Higher timeframes and other symbols](#higher-timeframes-and-other-symbols)
- [Provisional bars](#provisional-bars)
- [Alert conditions from an indicator](#alert-conditions-from-an-indicator)
- [Rust built-ins from Python](#rust-built-ins-from-python)
- [Using it on a chart](#using-it-on-a-chart)
- [Checklist](#checklist)

## Minimal indicator

```python
import joseph_script


class Midpoint(joseph_script.Indicator):
    """Plots the midpoint of each bar's range."""

    ID = "midpoint"
    TITLE = "Bar midpoint"
    OVERLAY = True
    INPUTS = {"color": joseph_script.Input("#ff9800", title="Color", group="Style")}

    def on_bar(self, ctx):
        bar = ctx.bar
        ctx.plot("Mid", (bar["high"] + bar["low"]) / 2, color=ctx.input("color"))
```

`on_bar` runs once per bar, oldest first. Each `ctx.plot(name, value)` call
sets the series value at the current bar; calling it again on the same bar
replaces the value.

## Price pane or separate pane

`OVERLAY = True` draws on the candles, sharing the price scale (moving
averages, bands, levels). `OVERLAY = False` opens a pane below the chart with
its own scale (oscillators, volume studies). Reference lines such as 30/70
belong in `hline`:

```python
class RelativeStrength(joseph_script.Indicator):
    ID = "my_rsi"
    TITLE = "Relative strength"
    OVERLAY = False
    INPUTS = {
        "length": joseph_script.Input(14, title="Length", minimum=1, maximum=500),
        "upper": joseph_script.Input(70, title="Upper band", minimum=50, maximum=100),
        "lower": joseph_script.Input(30, title="Lower band", minimum=0, maximum=50),
    }

    def __init__(self):
        self.previous = None
        self.gain = None
        self.loss = None
        self.count = 0

    def on_bar(self, ctx):
        length = int(ctx.input("length"))
        close = ctx.bar["close"]
        if self.previous is not None:
            change = close - self.previous
            up, down = max(change, 0.0), max(-change, 0.0)
            self.count += 1
            if self.gain is None:
                self.gain, self.loss = up, down
            else:  # Wilder smoothing
                self.gain = (self.gain * (length - 1) + up) / length
                self.loss = (self.loss * (length - 1) + down) / length
        self.previous = close
        value = None
        if self.count >= length:
            value = 100.0 if self.loss == 0 else 100 - 100 / (1 + self.gain / self.loss)
        ctx.plot("RSI", value, color="#7e57c2")
        ctx.hline("Upper", float(ctx.input("upper")))
        ctx.hline("Lower", float(ctx.input("lower")))
        ctx.fill("Upper", "Lower", color="#7e57c2", opacity=0.08)
```

## Keeping state between bars

A new instance is created for every run, so instance attributes are safe
running state. Prefer O(1) updates per bar:

| Need | Pattern |
| --- | --- |
| Rolling window | `collections.deque` plus a running sum |
| Recursive average (EMA, Wilder) | keep the previous value |
| Highest/lowest of the last N | a monotonic deque, or `max(self.window)` for small N |
| Values from earlier bars | your own list, or `ctx.series("close")[-n]` |

`ctx.series(...)` builds a new list each call. Use it sparingly inside
`on_bar`.

## Bands and fills

```python
upper = mean + width * deviation
lower = mean - width * deviation
ctx.plot("Basis", mean, color="#2962ff")
ctx.plot("Upper", upper, color="#f23645")
ctx.plot("Lower", lower, color="#089981")
ctx.fill("Upper", "Lower", color="#2962ff", opacity=0.1)
```

`fill` shades between two named plots or `hline` levels. Per-bar colours go in
the `color` argument of `plot` (for example green above zero, red below for a
histogram).

## Levels and drawings

Drawings are objects anchored to time and price. They persist from the bar
that created them until you delete or replace them. Give each one a stable
`id` so it is updated in place instead of creating a new object on every bar:

```python
def on_bar(self, ctx):
    if self.session_changed(ctx):
        high, low, close = self.previous_session
        pivot = (high + low + close) / 3
        start = ctx.bar["time_ms"]
        ctx.line(start, pivot, start + self.session_ms, pivot,
                 id=f"P:{start}", color="#ffb74d")
        ctx.label("P", time_ms=start, price=pivot, id=f"P-label:{start}")
```

Available: `line` (with `extend="right"` for rays), `polyline`, `box` for
zones, `label`, `linefill` between two lines, and fixed-position `table` for
dashboards. Remove an object with `ctx.delete(id)`. At most 500 drawings
exist at once, so delete old ones when you keep a rolling set (for example,
the last 20 zones).

Markers for the current bar: `plotshape`, `plotchar`, `plotarrow`. Colour the
bar or its background with `barcolor` and `bgcolor`.

## Higher timeframes and other symbols

Declare what you need, then read it with `ctx.request`:

```python
REQUESTS = {"daily": joseph_script.Request("1d", limit=300)}

def on_bar(self, ctx):
    closes = ctx.request("daily")
    if len(closes) >= 20:
        ctx.plot("Daily SMA 20", sum(closes[-20:]) / 20, style="step")
```

Only daily bars that had **closed** by the current chart bar are returned.
The current day's forming bar is never visible. `ctx.closed_bar("daily")`
returns the latest closed daily bar as a dict.

To look **inside** each chart bar (for example, to classify buying and
selling volume), declare an intrabar request and read it per bar:

```python
REQUESTS = {
    "lower": joseph_script.Request(
        "auto", intrabars=True, limit=3000, unless="taker_buy_volume"
    )
}

def on_bar(self, ctx):
    taker = ctx.bar.get("taker_buy_volume")
    if taker is None:
        parts = ctx.intrabars("lower")     # lower-timeframe bars in this bar
        ...
```

`unless="taker_buy_volume"` skips the extra download wherever the venue
already reports taker volume. The built-in Volume Delta is the full example.

For periods on the exchange calendar (sessions, trading weeks, months),
declare `PERIODS = ("1d", "1w", "1M")` and call `ctx.period("1d")` to get the
current period's start and the next period's start in UTC milliseconds. The
built-in Pivot Points uses this.

## Provisional bars

On a chart, the newest bar is still forming. Indicators are re-run every few
seconds with that bar included and `ctx.is_confirmed == False`, so lines
follow the live price. When the bar closes, the next run sees it confirmed.
Do not keep state that assumes a bar is final when `ctx.is_confirmed` is
false. Alerts called on a provisional bar are ignored.

## Alert conditions from an indicator

An indicator may publish conditions that users can turn into alerts:

```python
ctx.alertcondition(
    crossed_up, "Cross above", f"{ctx.instrument_id} crossed above the band",
)
```

See [Alerts](ALERTS.md) for how conditions become notifications.

## Rust built-ins from Python

The Rust built-in indicators (`crates/indicators`) are callable by registry ID from any Indicator, Alert, Strategy or Filter through `joseph_script.ta` — 103 registered ids: the 102 the [built-in catalogue](#the-built-in-catalogue) lists plus the Correlation Coefficient, which needs a second symbol. They need the `joseph_indicators` extension, which the
market engine installs with its `rust` extra (`uv sync --extra rust`, or
`make setup`; uv builds it from `crates/indicators-py` with maturin and a
Rust toolchain). The Market images ship it. Without it, calls raise
`ta.RustUnavailableError`. The isolated runner for
saved user scripts does not ship the extension yet, so today only built-in
and plugin scripts can use it.

```python
from joseph_script import ta


class RsiCross(joseph_script.Alert):
    def on_bar(self, ctx):
        rsi = ta.step(ctx, "rsi", length=14).values["rsi"]  # None in warm-up
        if rsi is not None and rsi > 70:
            ctx.alert(f"{ctx.instrument_id} RSI {rsi:.1f}")
```

- `ta.step(ctx, id, **inputs)` feeds the current bar to a stream kept in
  `ctx.state` and returns its values by plot ID. Unconfirmed bars are
  evaluated and rolled back.
- `ta.run(id, bars, inputs)` evaluates a whole series (`ctx.history`, tuples
  or columns) and returns every plot, color override and drawing.
- `ta.Stream(id, inputs)` updates bar by bar; `checkpoint()`/`restore()`
  replay a forming bar, or pass `confirmed=False` to `update`.
- `ta.ids()`, `ta.spec(id)` and `ta.validate(id, inputs)` list the
  registry and describe inputs, plots, levels, fills and offsets as plain
  dicts. Bad IDs, inputs, bars or time zones raise `ValueError` subclasses
  from `joseph_indicators` that name the problem.

Missing values are None, and the inputs and plot IDs are the Rust spec's
(EMA's plot is `ma`, for example). The Rust EMA seeds with the simple
average of the first `length` values and stays empty until then, as
TradingView's does.

### The built-in catalogue

With the extension installed (the default image), the catalogue lists the
102 Rust built-ins as `builtin:<id>` with OpenTern's registry IDs, names,
categories (Moving averages, Bands and channels, Trend, Oscillators,
Volatility, Volume) and default inputs, plots, levels and fills, for
example `builtin:supertrend` or `builtin:ichimoku`. The Correlation
Coefficient needs a second symbol and is callable only through
`joseph_script.ta`. `JOSEPH_SCRIPT_RUST_BUILTINS=false`
([settings](../OPERATIONS.md#market-engine)) turns the Rust catalogue off.

Every catalogue entry carries a structured `language` field — `rust` or
`python` (Pine scripts are tenant-owned and never enter the catalogue). The
indicator library badges every item with its language and offers an
**Indicator language** filter whenever a category has more than one language,
catalogue and owned scripts alike.

The Rust built-ins replace the Python built-ins they overlap. Retired ids
keep working as aliases, which `GET /v1/scripts/catalog` lists under
`aliases` and which runs, alerts and the Terminal's saved studies follow:

| Retired id | Runs | Inputs |
|---|---|---|
| `builtin:rust-<id>` (the earlier opt-in catalogue) | `builtin:<id>` | unchanged |
| `builtin:sma`, `builtin:ema` | the Rust `sma`, `ema` | `color` becomes the `MA` plot color |
| `builtin:rsi` | the Rust `rsi` | `color` becomes the `RSI` plot color; `upper`, `middle`, `lower` the band levels |
| `builtin:atr` | the Rust `atr` | `color` becomes the `ATR` plot color |
| `builtin:bollinger_bands` | `builtin:bb` | `*_color` become plot colors |
| `builtin:pivot_points` | `builtin:pivots_std` | `period` becomes `tf`, `pivots_back` `back`, `show_labels` `labels` |

The engine drops the retired style inputs; the Terminal moves them into the
study's style. Without the extension (or with the setting off) the Python
built-ins serve their ids, and DEMO mode always uses them.

## Using it on a chart

1. Open the **Python editor**, choose **Indicator**, paste or write the source,
   **Validate**, then **Save version** (each save is an immutable version).
2. **Preview on closed bars** runs it on the active chart.
3. Add it from the indicator picker under **My scripts**. Scripts written
   elsewhere can be brought in with **Import** in the same dialog (see
   [Importing script files](README.md#importing-script-files)). Each chart keeps its
   own inputs, style and visibility. The legend's gear opens the settings
   generated from `INPUTS`, `{}` opens the source, the eye hides it and the
   cross removes it.

The picker has **Built-ins**, **Plugins**, **My scripts** and **My
collection**, with search and categories (from `CATEGORY`). Open a built-in's
source with `{}`, paste it into a new indicator in the editor, and change it
from there. Operator-installed packages appear under **Plugins** (see [Plugin
packages](PLUGIN_PACKAGES.md)).

Built-in indicators: the [Rust catalogue](#the-built-in-catalogue), plus the
Python `builtin:anchored_vwap` (Anchored VWAP), `builtin:regression_channel`
(Anchored Regression Channel), `builtin:volume_delta` and
`builtin:smart_money` (Smart Money Composite). The Python `builtin:sma`,
`builtin:ema`, `builtin:bollinger_bands`, `builtin:rsi`, `builtin:atr` and
`builtin:pivot_points` serve DEMO mode and engines without the extension. New
charts start with EMA, Volume Delta and Pivot Points. The anchored VWAP and
regression channel drawing tools run their built-ins with the anchor as an
input.

`builtin:smart_money` ports the TradingMCP smart-money service. It splits the
tape into three MCDX-style RSI families (banker 50, hot money 40, retail 14),
smooths a 34-bar stochastic of the typical price into a fund-flow oscillator,
and scores a 0–100 volume-flow composite from CMF, MFI, the normalised OBV
trend and the up/down balance; verdict bands sit at 70/58 for accumulation and
42/30 for distribution, and the three families vote into a consensus. It plots
Composite, Oscillator, Banker, Hot money and Retail, keeps CMF, MFI, OBV trend
and Up/down in the data window, and publishes banker entry/exit and
smart-money in/out alert conditions. The scores read institutional behaviour
from price and volume statistics only — they are proxies, not fund-flow data,
and not investment advice. The screener recipe that ranks constituents by the
composite lives in the [MCP agent guide](../agent/MCP_AGENT_GUIDE.md).

## Checklist

- [ ] One class, inherits `joseph_script.Indicator`, implements `on_bar(self, ctx)`.
- [ ] `OVERLAY` matches the scale of the values.
- [ ] Every tunable number is an `Input` with sensible bounds.
- [ ] Warm-up bars plot `None`, never a made-up value.
- [ ] O(1) work per bar; no full recomputation of history.
- [ ] Drawings use stable ids; old ones are deleted.
- [ ] No look-ahead: no future bars, higher-timeframe data only from `ctx.request`.
