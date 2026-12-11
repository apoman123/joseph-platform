# Developing alerts

An alert is a `joseph_script.Alert` subclass. It evaluates bars and
publishes named **conditions** with `ctx.alert` or `ctx.alertcondition`. An
enabled alert job delivers new conditions to your notification destinations,
as often as its [frequency](#frequencies) allows. A job can also watch a
price level without any script ([quick price alerts](#quick-price-alerts)).
Alerts never place orders. Read the [overview](README.md) first.

## Contents

- [Minimal alert](#minimal-alert)
- [Conditions](#conditions)
- [Crossing logic](#crossing-logic)
- [Messages and severity](#messages-and-severity)
- [Turning a script into a running alert](#turning-a-script-into-a-running-alert)
- [Frequencies](#frequencies)
- [Quick price alerts](#quick-price-alerts)
- [Alert messages and placeholders](#alert-messages-and-placeholders)
- [Expiry and states](#expiry-and-states)
- [Live evaluation and its cost](#live-evaluation-and-its-cost)
- [A script's own frequency (Pine `alert()`)](#a-scripts-own-frequency-pine-alert)
- [Delivery and deduplication](#delivery-and-deduplication)
- [Alerts from indicators and strategies](#alerts-from-indicators-and-strategies)
- [Alerts from a study's plots and alert conditions](#alerts-from-a-studys-plots-and-alert-conditions)
- [Checklist](#checklist)

## Minimal alert

```python
import joseph_script


class CloseAbove(joseph_script.Alert):
    """Notifies when a bar closes above a level."""

    ID = "close_above"
    TITLE = "Close above level"
    INPUTS = {"level": joseph_script.Input(100.0, title="Level")}

    def on_bar(self, ctx):
        level = float(ctx.input("level"))
        ctx.alertcondition(
            ctx.bar["close"] > level,
            "close_above",
            f"{ctx.instrument_id} closed at {ctx.bar['close']} above {level}",
        )
```

## Conditions

| Call | Meaning |
| --- | --- |
| `ctx.alert(message, name="alert", severity="INFO")` | Records the condition `name` on the current bar |
| `ctx.alertcondition(condition, title, message, severity="INFO")` | Same, only when `condition` is true |

- `name`/`title` is the stable condition id (1–64 characters). It is part of
  the deduplication key, so keep it constant and do not put prices in it.
- One event per condition name per bar; a second call on the same bar
  replaces the first.
- Calls on a provisional (unconfirmed) bar are ignored, except when a live
  alert job runs an alert script: then the forming bar is the last bar and
  its conditions count (see [Frequencies](#frequencies)). Gate a condition
  on `ctx.is_confirmed` when it must only hold on closed bars.

## Crossing logic

"Crossing" means the relation changed between the previous bar and this one.
Keep the previous relation on `self`:

```python
def __init__(self):
    self.was_above = None

def on_bar(self, ctx):
    above = ctx.bar["close"] > float(ctx.input("level"))
    if self.was_above is False and above:
        ctx.alert("Crossed up", name="cross_up")
    if self.was_above is True and not above:
        ctx.alert("Crossed down", name="cross_down")
    self.was_above = above
```

Comparing only the current bar (`close > level`) fires on every bar above the
level. Usually you want the crossing.

## Messages and severity

Messages are plain text up to 500 characters. Include the symbol, the value
that triggered and the threshold. Severity is `INFO`, `WARNING`, `ENTRY` or
`CRITICAL`. Destinations can filter by severity, and quiet hours respect it.

## Turning a script into a running alert

In the terminal, open the **Alert manager** panel and choose **Create
alert**:

1. **Condition**: a built-in alert (see the table below), or one of your own
   alert, indicator or strategy scripts.
2. **Symbol** and **timeframe**.
3. **Inputs**: generated from the script's `INPUTS`.
4. **History**: closed bars evaluated per check (2–2,000). Choose enough for
   the warm-up of averages and oscillators.
5. **Destinations**: your notification subscriptions (Telegram, WhatsApp, Web
   Push and others). The in-app alert log always receives the event.
6. **Trigger** (the [frequency](#frequencies)), **Expires** and **Message**
   (see below).
7. **Sound** and **Repeat**: this alert's own tone and repeat in the app,
   or *Default* (see [per-alert sound](#per-alert-sound)).
8. **Enabled**.

The same through the API:

```http
POST /v1/script-alerts
{"script_id": "builtin:ma-cross", "version": 0,
 "instrument_id": "binance:perp:BTCUSDT", "tf": "15m",
 "inputs": {"fast_length": 9, "slow_length": 21, "ma_type": "EMA"},
 "history_bars": 300,
 "subscription_ids": ["<subscription id>"], "enabled": true}
```

Older clients that send only these fields get a script alert that fires once
per bar close, never expires and uses the script's message. Optional fields
add a [frequency](#frequencies), an [expiry](#expiry-and-states), a
[message](#alert-messages-and-placeholders), a
[study condition](#alerts-from-a-studys-plots-and-alert-conditions) and a
[sound](#per-alert-sound).

`version` pins your own scripts to an immutable version. Use `0` for built-in
and plugin scripts, which are pinned to their installed source hash instead.
If that code changes, the job reports an error and stops until you save it
again. List, update and delete jobs with `GET /v1/script-alerts`,
`PUT /v1/script-alerts/{job_id}` and `DELETE /v1/script-alerts/{job_id}`.

Built-in alerts:

| Id | Conditions (event names) |
| --- | --- |
| `builtin:price-cross` | `crossing-up`, `crossing-down` a level |
| `builtin:channel` | entering, exiting, inside or outside a price channel |
| `builtin:ma-cross` | fast/slow moving-average cross (EMA or SMA) |
| `builtin:rsi-level` | `rsi-overbought`, `rsi-oversold` |
| `builtin:volume-spike` | `volume-spike` versus the average volume |
| `builtin:percent-change` | `move-up`, `move-down` over N bars |
| `builtin:breakout` | `new-high`, `new-low` over N bars |

Built-in and plugin alerts run inside the market engine. Your own scripts
need the isolated runtime enabled.

## Frequencies

`frequency` follows TradingView's trigger options:

| Value | Terminal | Fires | Evaluated on |
| --- | --- | --- | --- |
| `only_once` | Only once | On the first trigger; the job then becomes **Triggered** and stops | Live prices (the forming bar) |
| `once_per_bar` | Once per bar | On the first trigger in each bar of the job's timeframe | Live prices |
| `once_per_bar_close` | Once per bar close (default) | Once per closed bar on which the condition holds, judged on the bar's final values | Closed bars |
| `every_time` | Every time | On every trigger, at most once a second | Live prices |

Once-per-bar-close jobs are checked about every 10 seconds on newly closed
bars, as before. The other three are evaluated by the live engine on the
Market service's live candle stream (see
[Live evaluation](#live-evaluation-and-its-cost)): a price alert on every
update, a script alert at most once a second per symbol and timeframe.
For script alerts on live prices, alert and indicator scripts run with the
forming bar as their last bar; strategies run on closed bars only (their
simulated orders need closed bars), so their conditions count from the bar
that just closed. Bars that closed before the job was saved never fire.

## Quick price alerts

A price alert needs no script. Send `"condition": "price"` and a `price`
object instead of `script_id`, `version` and `inputs`:

```http
POST /v1/script-alerts
{"condition": "price",
 "price": {"operator": "crossing_up", "value": "64000", "source": "close"},
 "instrument_id": "binance:perp:BTCUSDT", "tf": "15m",
 "frequency": "once_per_bar", "message": "{{ticker}} crossed 64k at {{close}}",
 "subscription_ids": ["<subscription id>"], "enabled": true}
```

| Field | Values |
| --- | --- |
| `operator` | `crossing`, `crossing_up`, `crossing_down`, `greater_than`, `less_than` |
| `value` | The level, a decimal string (`"64000"`, `"0.00012"`) |
| `source` | `close` (the last price, the default), `open`, `high`, `low`, `hl2`, `hlc3`, `ohlc4` |

- A crossing needs the source to come from the other side of the level: a
  price that touches the level and turns back is not a crossing, and after a
  save or restart the first update only tells which side the price is on.
- Greater than and less than hold on every update (or closed bar) past the
  level, so pair them with Only once, Once per bar or Once per bar close.
- Averages are compared exactly (`high + low > 2 × value` for `hl2`), so both
  Market services decide alike.
- The job's `title` is the condition's summary, such as `Price crossing up
  64000`; the signal's `strategy_id` is `price-alert` and its `condition` the
  operator.

## Alert messages and placeholders

`message` (up to 1,000 characters) replaces the script's message, or the
price alert's default `BTCUSDT: Price crossing up 64000`. Placeholders are
filled when the alert fires:

| Placeholder | Value |
| --- | --- |
| `{{ticker}}` | Symbol, `BTCUSDT` |
| `{{exchange}}` | Venue, `BINANCE` |
| `{{interval}}` | Job timeframe, `15m` |
| `{{open}}`, `{{high}}`, `{{low}}`, `{{close}}`, `{{volume}}` | The evaluated bar (the forming bar for live fires), plain decimals |
| `{{time}}` | Start of the evaluated bar, `2026-11-24T16:45:00Z` |
| `{{timenow}}` | Fire time, same format |

Spaces inside the braces are allowed (`{{ close }}`); unknown placeholders
such as `{{plot_0}}` stay as written. The Alert manager lists a job under
the message's first line, with the condition's summary under it. An empty
message keeps the script's own message.

## Expiry and states

- `expires_ms` (UTC epoch milliseconds, optional) stops the job: at or after
  it, the job becomes **Expired** and fires no more. Saving an enabled job
  whose expiry has passed is refused (`expires_ms must be in the future`).
  The Terminal offers Never, 1, 7, 30, 90 or 365 days.
- `state` is `active`, `triggered` (an only-once job that fired) or
  `expired`. Pausing is `enabled: false`, so the Terminal shows Paused,
  Active, Triggered, Expired or Error. Saving a job again makes it active and
  clears its firing state.
- `emitted` counts the fires (signals recorded), `last_fired_ms` is the time
  of the last fire and `fired_bar_ms` the start of its bar. They are stored
  on the job, so after a restart a once-per-bar job does not fire again in
  the same bar, every time keeps its one-second spacing and a triggered or
  expired job stays stopped.

## Live evaluation and its cost

Both Market services run a live engine (`scripts/live_alerts.py`,
`crates/market-engine/src/alerts/live.rs`). It reloads the enabled, active
live jobs from the database at startup, every 5 seconds and right after a
save or delete in the same service, so jobs survive restarts and edits made
through the other service are picked up. It opens one market subscription
per symbol and timeframe that has live jobs (the same feed the chart
WebSocket uses) and closes it when the last of them goes away. A feed error
shows on the jobs as their error until the feed recovers; the engine
resubscribes after 30 seconds.

What it costs, and how it is bounded:

- **Price alerts** compare decimals on every update of their series. Measured
  on the Python service (DEMO venue, SQLite, one core of a shared machine):
  1,000 price jobs on one symbol over 200 updates took 0.47 s, about 2.3 µs
  per job and update, including the stream plumbing; the Rust service took
  0.08 s, about 0.4 µs per job and update.
- **Script alerts** never run per update. An update marks its series dirty;
  the series runs its script jobs at most once per
  `JOSEPH_ALERT_LIVE_INTERVAL_S` (default 1 s) on the newest candle, so the
  updates in between coalesce. Jobs that pin the same script, version, inputs
  and history share one run (across tenants for built-in and plugin
  scripts), and at most `JOSEPH_ALERT_LIVE_CONCURRENCY` (default 2) runs
  execute at once across all series. Each run still goes through the script
  engine's own limits: its worker slots, run time limit, input and output
  bounds, and the result cache. Measured: a live run of `builtin:channel` on
  300 bars took 9.7 ms in the Python service (in process) and 27 ms in the
  Rust service (through its Python worker process); in both, 100 updates to
  20 identical every-time jobs on one symbol within 4 seconds cost 4 runs
  and 80 job checks, where running every job on every update would have
  cost 2,000 runs.
- Re-run the measurement with
  `JOSEPH_MEASURE_LIVE_ALERTS=1 uv run pytest -p no:cacheprovider tests/integration/scripts/test_live_alerts.py -k costs`
  in `joseph-market-engine`, and
  `cargo test -p joseph-market-engine --test live_alerts -- --ignored live_alert_costs --nocapture`
  for the Rust service.

Run one Market service per database: two services on one database would
each evaluate the live jobs (bar-based keys deduplicate, every-time fires
would not).

## A script's own frequency (Pine `alert()`)

Pine's `alert(message, freq)` carries its own frequency
(`alert.freq_all`, `alert.freq_once_per_bar`,
`alert.freq_once_per_bar_close`). The job model is ready for it:
`effective_frequency(job_frequency, event_frequency)` in
`scripts/alert_triggers.py` (Rust `alerts::triggers::effective_frequency`)
returns the frequency that judges one event:

- an event with a frequency (spelled `alert.freq_all`, `freq_all` or `all`,
  and likewise for the other two) is judged by it;
- an only-once job always fires once, whatever the event says;
- events without one (every `joseph_script` alert today) use the job's
  frequency.

The live engine calls it for every script event with the event's optional
`freq` (`ScriptAlertEvent.freq`), which a Pine `alert()` call sets
([Pine scripts](PINE_SCRIPTS.md#alerts-and-alert-jobs)); `alertcondition()`
events and every `joseph_script` alert leave it out. A job whose own frequency is once
per bar close is evaluated on closed bars only, so a script's
`alert.freq_all` fires at most once per closed bar there; save the job with
Every time or Once per bar to let the script's frequency act on the forming
bar.

## Delivery and deduplication

- Once-per-bar-close jobs evaluate only bars that closed after the job's
  checkpoint; live jobs only bars that close after the job was saved.
  Enabling, editing or restarting never replays history.
- Each fire becomes one signal of kind `CUSTOM_ALERT` in mode `ALERT_ONLY`.
  Its key combines tenant, job, version (or source hash), condition name and
  bar, and for live fires the frequency and the save time (only once, once
  per bar) or the fire time (every time), so a fire is delivered once even
  across restarts.
- Delivery goes through the durable outbox to the selected destinations,
  respecting each destination's severity filter and quiet hours.
- Alert signals are never forwarded to the execution engine. An alert cannot
  place an order.

## Alerts from indicators and strategies

Indicators and strategies can call `ctx.alert` and `ctx.alertcondition` too.
An alert job can run them, so a study's conditions can notify you without a
separate alert script.

In the Terminal, the bell in an indicator's legend row creates such a job
from the study on the chart: its script, version and the inputs it runs
with there, on the chart's symbol and timeframe, watching one of its plots,
one of its alert conditions or any `alert()` call (next section). Price
alerts are created on the chart too: **Alt+A** at the pointer's price, the
top bar's **Alert** button, the chart's right-click *Add alert at …* and
the **+** beside the price scale. Each active price alert shows as a line
with a tag on the price scale; dragging it saves the new `price.value`
(`PUT /v1/script-alerts/{job_id}` with the job's other fields unchanged,
which re-arms it), and **Ctrl+Z** undoes the move the same way. See the
[user manual](../USER_MANUAL.md#alerts-on-the-chart) for the pop-up card,
the sound and the Stop button of device notifications.

## Alerts from a study's plots and alert conditions

A script alert job may carry a `study` condition that chooses which outputs
of its script fire it. Without one, every alert event of the script fires
(the behaviour above). Send it next to `script_id`, `version` and `inputs`
(the inputs snapshot of the study on your chart):

```http
POST /v1/script-alerts
{"script_id": "builtin:rsi", "version": 0,
 "inputs": {"length": 14},
 "study": {"kind": "plot", "plot": "RSI", "operator": "crossing_up",
           "value": "70"},
 "instrument_id": "binance:perp:BTCUSDT", "tf": "15m",
 "frequency": "once_per_bar_close", "enabled": true}
```

| `kind` | Fields | Fires on |
| --- | --- | --- |
| `plot` | `plot`, `operator`, and either `value` or `other_plot` | Each bar where the plot compared with the value (or with the other plot on the same bar) meets the operator |
| `alertcondition` | `name` | The events of the alert condition titled `name` |
| `alert` | none | Any `alert()` call |

- `plot` and `other_plot` are plot names as the run reports them
  (`PlotSeries.name`, 1–64 characters); `value` is a decimal string;
  `operator` is one of the [price alert operators](#quick-price-alerts),
  with the same rules: a crossing needs the plot to come from the other
  side, and touching the level does not count.
- A bar where the plot, or the other plot, has no value (warm-up, `na`) is
  skipped without forgetting which side the plot was on.
- A plot event's condition name is the operator (`crossing_up`), and its
  message the condition's summary (`RSI crossing up 70`), which your own
  `message` replaces as usual.
- `alertcondition` matches the events with that name whose source is a
  Pine `alertcondition()` or a Python `ctx.alertcondition`/`ctx.alert`.
  `alert` matches Pine `alert()` events and Python events (Python events
  carry no source). Strategy order fills fire only without a `study`.
- A plot that the script does not draw is reported as the job's error
  (`the script has no plot named "EMA"`) until you save it again.
- Live jobs of indicators and alert scripts see the plot's value on the
  forming bar; strategies, closed bars only (see
  [Frequencies](#frequencies)).

The job's `title` is the script's name and the condition's summary:
`Relative Strength Index: RSI crossing up 70`,
`My study: Fast crossing Slow`, `My study: Long entry` or
`My study: Any alert() call`.

A save is refused (`422`) when a price alert carries a `study` (`a price
alert takes no study condition`) or when a condition lacks or adds fields:
`a plot condition needs a plot, an operator and either a value or another
plot`, `an alertcondition condition needs only the condition's name`,
`an alert() condition takes no plot, operator, value or name`.

### Per-alert sound

Any job may also carry `sound`, which the Market services store and return
but never use: the Terminal plays it when the alert fires.

```json
"sound": {"tone": "harp", "repeat": 3}
```

`tone` is `chime`, `marimba`, `harp`, `ping`, `beep` or `alarm`; `repeat` is
how many times the tone plays, 0 to 100, where 0 means until you stop it.
Either may be left out to use the Terminal's default. `study` and `sound`
are left out of a job that does not set them, so jobs saved before they
existed keep their stored JSON exactly.

## Checklist

- [ ] One class, inherits `joseph_script.Alert`, implements `on_bar(self, ctx)`.
- [ ] Stable condition names; data goes in the message, not the name.
- [ ] Crossings compare against the previous bar.
- [ ] Enough history requested for the warm-up of averages and oscillators.
