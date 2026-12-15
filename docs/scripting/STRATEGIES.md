# Developing strategies

A strategy is a `joseph_script.Strategy` subclass. Like an indicator it reads
closed bars and can draw, and it also places **orders** on a simulated
broker. The same class is used for backtests on the chart, for alert-only
signals, and for paper, shadow and (with consent) live deployments. Read the
[overview](README.md) first.

Python strategies, [Rust strategies](RUST_SCRIPTS.md#strategies) and
[Pine strategies](PINE_SCRIPTS.md#strategies) all run on one broker
emulator, `joseph-backtest`, which fills orders by TradingView's strategy
rules. The same orders get the same fills and the same Strategy Report in
any language and in either Market service.

## Contents

- [Minimal strategy](#minimal-strategy)
- [Typed inputs and dialog parameters](#typed-inputs-and-dialog-parameters)
- [How orders fill](#how-orders-fill)
- [Order API](#order-api)
- [Properties](#properties)
- [Position and account state](#position-and-account-state)
- [Trade statistics](#trade-statistics)
- [The original order calls](#the-original-order-calls)
- [Backtesting and the Strategy Report](#backtesting-and-the-strategy-report)
- [Keeping runs in the backtest history](#keeping-runs-in-the-backtest-history)
- [How the host checks a run](#how-the-host-checks-a-run)
- [From backtest to signals and orders](#from-backtest-to-signals-and-orders)
- [What is not supported yet](#what-is-not-supported-yet)
- [Checklist](#checklist)

## Minimal strategy

```python
import joseph_script


class MovingAverageCross(joseph_script.Strategy):
    """Goes long when the fast average crosses above the slow one."""

    ID = "ma_cross"
    TITLE = "Moving average cross"
    OVERLAY = True
    INPUTS = {
        "fast": joseph_script.Input(10, title="Fast length", minimum=1, maximum=500),
        "slow": joseph_script.Input(30, title="Slow length", minimum=2, maximum=1000),
    }
    PROPERTIES = {
        "initial_capital": 10000,
        "default_qty_type": "percent_of_equity",
        "default_qty_value": 10,
        "commission_type": "percent",
        "commission_value": 0.05,
    }

    def __init__(self):
        self.previous = None

    def on_bar(self, ctx):
        fast = ctx.sma(length=int(ctx.input("fast")))
        slow = ctx.sma(length=int(ctx.input("slow")))
        ctx.plot("Fast", fast, color="#2962ff")
        ctx.plot("Slow", slow, color="#ff9800")
        if fast is None or slow is None:
            return
        above = fast > slow
        if self.previous is False and above:
            ctx.strategy.entry("Long", "long")
            ctx.strategy.exit("Bracket", "Long", profit=400, loss=200)
        elif self.previous is True and not above:
            ctx.strategy.close("Long", comment="cross down")
        self.previous = above
```

`profit` and `loss` are in ticks (the instrument's tick size). With
`process_orders_on_close` off (the default), the entry fills at the next
bar's open and the bracket waits for price to reach either level.

## Typed inputs and dialog parameters

An `Input` can declare the same typed control as a Pine `input.*`
function with `kind`, plus the settings-dialog parameters:

```python
INPUTS = {
    "length": joseph_script.Input(
        20, kind="int", title="Length", minimum=1, maximum=500, step=1,
        group="Params", display=("status_line", "data_window"),
    ),
    "mode": joseph_script.Input("Fast", kind="enum", options=("Fast", "Slow")),
    "resolution": joseph_script.Input("60", kind="timeframe", inline="params"),
    "active_length": joseph_script.Input(
        10, kind="int", title="Active length",
        active=lambda values: values["use_filter"],
    ),
}
```

- `kind` is one of `int`, `float`, `bool`, `string`, `color`, `source`,
  `symbol`, `timeframe`, `session`, `time`, `price`, `text_area` or
  `enum` (the Pine `input.*` functions, one per kind); the default must
  fit the kind, and a run's value is checked against it. Without a kind
  the dialog infers the control from the default.
- `inline` shares one dialog row between inputs; `confirm` asks for the
  value when the study is added; `display` names the dialog surfaces the
  value shows on (`status_line`, `data_window`); `group` and `tooltip`
  lay the field out and describe it.
- `active` is a Pine-style `active=` rule: a callable of the run's input
  values returning whether the input is active. The declaration records
  only an `active_rule` marker; in no engine is the rule evaluated at run
  time yet.

The Rust SDK's `Input` declares the same surface with `.kind(...)`,
`.inline(...)`, `.confirm(...)`, `.display(...)` and `.active(...)`;
the language-matrix test (`crates/script-runner/tests/guests.rs`)
checks that all three languages declare the same inputs.

## How orders fill

The broker emulator follows TradingView's rules; the
[`joseph-backtest` README](../../crates/backtest/README.md#fill-rules) has
them in full. In short:

- **When.** `on_bar` runs on each bar's close. An order placed there fills
  on a later bar: market orders at the next bar's open, or at the same
  close with `process_orders_on_close`.
- **The price path.** Limit, stop and stop-limit orders and exit brackets
  fill along each bar's path: open, then the nearer of high and low, then
  the other, then close. A level the open has already passed fills at the
  open (a gap).
- **Costs.** Commission is charged on every fill (percent of value, cash per
  contract or cash per order). Slippage is a number of ticks against market
  and stop fills; limits fill at their price or better.
- **Margin.** An entry whose margin the account can't pay is not opened, and
  a margin call liquidates part of a position that has used up the funds.
- **Signals for live use** come from orders still waiting after the newest
  closed bar, so the execution engine acts on the next bar, as the backtest
  does.

An order placed on the last bar stays waiting: the Report lists it under
`pending`, and the run's `metrics.unfilled_intents` counts it.

## Order API

`ctx.strategy` has one method per Pine `strategy.*` call, with the same
names, arguments and rules. Directions are `"long"` and `"short"`. Prices are
in quote units, `profit`, `loss`, `trail_points` and `trail_offset` in ticks.

| Call | Pine | Effect |
| --- | --- | --- |
| `entry(id, direction, qty=None, *, limit=None, stop=None, oca_name="", oca_type="none", comment="", alert_message="", disable_alert=False, when=True)` | `strategy.entry` | Enters a position, reversing an opposite one. Market without `limit` and `stop`, otherwise limit, stop or stop-limit. Follows `pyramiding` |
| `order(id, direction, qty=None, *, limit=None, stop=None, oca_name="", oca_type="none", comment="", alert_message="", disable_alert=False, when=True)` | `strategy.order` | Buys or sells, netting against the position; ignores `pyramiding` |
| `exit(id, from_entry="", *, qty=None, qty_percent=None, profit=None, limit=None, loss=None, stop=None, trail_price=None, trail_points=None, trail_offset=None, oca_name="", comment="", comment_profit="", comment_loss="", comment_trailing="", alert_message="", alert_profit="", alert_loss="", alert_trailing="", disable_alert=False, when=True)` | `strategy.exit` | A bracket on the open entry `from_entry` (every entry when empty): target, stop and trailing stop. Placed again, it replaces the bracket and keeps the trailing stop's progress |
| `close(id, *, comment="", qty=None, qty_percent=None, immediately=False, alert_message="", disable_alert=False, when=True)` | `strategy.close` | Closes the entry `id` at market; `immediately` fills at this close |
| `close_all(*, comment="", immediately=False, alert_message="", disable_alert=False, when=True)` | `strategy.close_all` | Closes the whole position at market |
| `cancel(id)`, `cancel_all()` | `strategy.cancel`, `strategy.cancel_all` | Cancels waiting entries, orders and exits |
| `risk.allow_entry_in(direction)`, `risk.max_drawdown(value, percent=False)`, `risk.max_intraday_loss(value, percent=False)`, `risk.max_cons_loss_days(count)`, `risk.max_intraday_filled_orders(count)`, `risk.max_position_size(contracts)` | `strategy.risk.*` | Risk rules; a rule that halts trading cancels the waiting orders and closes the position |

- **Ids.** An order with the id and kind of a waiting order replaces it. An
  entry or order without `qty` is sized when it is placed, at that bar's
  close. Ids name the
  entries an exit or close refers to, and `close_entries_rule` decides which
  entries exits close first: `"FIFO"` (the default, oldest first) or `"ANY"`
  (the entry named in `from_entry`).
- **Quantity.** Without `qty`, an order uses the strategy's default size
  (`default_qty_type` and `default_qty_value`). Cash and percent-of-equity
  sizes round down to the instrument's minimum quantity.
- **OCA groups.** Orders that share `oca_name` form a group. With
  `oca_type="cancel"`, a fill cancels the others; with `"reduce"`, it
  reduces them by the filled quantity.
- **Bounds.** Ids are 1 to 64 characters, comments at most 120. Quantities
  and prices must be finite and above zero, tick distances and risk limits
  zero or more, and `qty_percent` at most 100. A call out of bounds raises
  `ValueError` (Pine silently ignores such calls instead). A strategy may
  place at most 64 orders per bar and 100,000 per run.

### Order alerts

Every order call takes the same alert arguments as Pine's, and the fills
raise alerts alike in all three languages:

- `when=False` skips the call entirely: nothing is placed and no order is
  recorded, as TradingView does.
- `disable_alert=True` fills the order but raises no alert for it.
- `alert_message` sets the message the order's fills raise; `strategy.exit`
  adds `alert_profit`, `alert_loss` and `alert_trailing` for the target,
  stop and trailing legs. The latest placement of an order wins.
- A reversal raises one alert for both of its legs.

Each strategy declares its alert-message template — Pine with the
`//@strategy_alert_message` annotation, Python with the `ALERT_MESSAGE`
class attribute, Rust with `Declaration::alert_message` — and every fill
renders it with the `{{strategy.*}}` placeholders, or TradingView's default
template when none is declared:

```
Order {{strategy.order.action}} @ {{strategy.order.contracts}} filled on
{{ticker}}. New strategy position is {{strategy.position_size}}
```

The placeholders are `{{strategy.order.action}}` (buy or sell),
`{{strategy.order.contracts}}`, `{{strategy.order.price}}` (rounded to the
tick), `{{strategy.order.id}}`, `{{strategy.order.comment}}` and
`{{strategy.order.alert_message}}`; `{{strategy.position_size}}`,
`{{strategy.prev_market_position}}`, `{{strategy.market_position}}`,
`{{strategy.market_position_size}}`, `{{strategy.prev_market_position_size}}`
(flat, long or short, and their sizes); and `{{ticker}}`. Alerts with an
empty message fall back to the event name, and a fill a risk rule forced
renders the order's template.

## Properties

`PROPERTIES` holds the strategy's `strategy()` properties, with Pine's
argument names. Anything left out takes TradingView's default, except the
initial capital, which defaults to 10,000.

| Property | Default | Meaning |
| --- | --- | --- |
| `initial_capital` | 10,000 | Starting equity |
| `default_qty_type`, `default_qty_value` | `"fixed"`, 1 | Size of orders without `qty`: `"fixed"` contracts, `"cash"` or `"percent_of_equity"` |
| `pyramiding` | 0 | Most entries in one direction (0 and 1 both mean one) |
| `commission_type`, `commission_value` | `"percent"`, 0 | `"percent"` of value, `"cash_per_contract"` or `"cash_per_order"` |
| `slippage` | 0 | Ticks against market and stop fills |
| `process_orders_on_close` | false | Fill market orders at the close they were placed on |
| `margin_long`, `margin_short` | 100 | Margin in percent of the position's value; 0 never checks |
| `close_entries_rule` | `"FIFO"` | Which entries exits close first |
| `backtest_fill_limits_assumption` | 0 | Ticks price must trade past a limit before it fills |
| `risk_free_rate` | 2 | Annual percent for Sharpe and Sortino |

A run may replace any of them with `strategy_properties`, as the Strategy
Tester's Properties tab does, for Pine and SDK strategies alike:

```http
POST /v1/scripts/{script_id}/run
{"instrument_id": "binance:perp:BTCUSDT", "tf": "1h", "limit": 2000,
 "inputs": {"fast": 12},
 "strategy_properties": {"initial_capital": 5000, "pyramiding": 2,
                         "commission_type": "percent", "commission_value": 0.1}}
```

The run's older fields still apply under `strategy_properties`:
`initial_equity` (when it is not the default 10,000), `commission_bps`
(percent commission of `bps / 100`) and `slippage_bps` (converted to whole
ticks at the first bar's open). The instrument gives the tick size and the
minimum quantity, as `syminfo.mintick` and `syminfo.mincontract` do in Pine.

The catalog lists declared properties under `strategy`, and the Report's
Properties tab shows the ones a run used. An unknown property is refused.

## Position and account state

| Member | Meaning |
| --- | --- |
| `ctx.strategy.position_size` | Signed position (positive long, negative short) |
| `ctx.strategy.position_avg_price` | Average entry price, `None` when flat |
| `ctx.strategy.position_entry_name` | The entry id that opened the position; empty when flat |
| `ctx.strategy.equity` | Initial capital plus net profit plus open profit, at the close |
| `ctx.strategy.open_profit`, `ctx.strategy.net_profit` | Open profit at the close; profit of closed trades |
| `ctx.strategy.commission_paid`, `ctx.strategy.initial_capital` | Commission so far; starting equity |
| `ctx.strategy.account_currency` | The run's account currency; empty when none is declared |
| `ctx.strategy.open_trades`, `ctx.strategy.closed_trades` | Lists of open and closed trades (entry id, side, quantity, prices, bars, times, commission, profit) |
| `ctx.strategy.pending_orders`, `ctx.strategy.fills` | Orders waiting and every fill |
| `ctx.strategy.default_qty(price)`, `ctx.strategy.default_entry_qty(price)` | The default size if an order filled at `price` |
| `ctx.strategy.convert_to_account(value)`, `ctx.strategy.convert_to_symbol(value)` | Convert an amount between the symbol's and the account's currency |
| `ctx.position_size`, `ctx.equity`, `ctx.cash` | Shortcuts; `cash` is equity minus the position marked at the close |

## Trade statistics

The same aggregates Pine's `strategy.*` variables read, over the closed
trades and the equity curve so far:

| Member | Meaning |
| --- | --- |
| `ctx.strategy.win_trades`, `ctx.strategy.loss_trades`, `ctx.strategy.even_trades` | Closed trades with a positive, negative or zero profit |
| `ctx.strategy.gross_profit`, `ctx.strategy.gross_loss` | Sum of the winning profits; sum of the losing losses as a positive amount |
| `ctx.strategy.gross_profit_percent`, `ctx.strategy.gross_loss_percent` | Those as a percent of the initial capital |
| `ctx.strategy.avg_trade`, `ctx.strategy.avg_winning_trade`, `ctx.strategy.avg_losing_trade` | Mean profit of all, winning and losing trades; `None` when there are none |
| `ctx.strategy.avg_trade_percent`, `ctx.strategy.avg_winning_trade_percent`, `ctx.strategy.avg_losing_trade_percent` | Those means as percents of each trade's entry value |
| `ctx.strategy.max_runup`, `ctx.strategy.max_runup_percent` | Largest close-to-close run-up of equity; percent of the trough it rose from |
| `ctx.strategy.max_drawdown`, `ctx.strategy.max_drawdown_percent` | Largest close-to-close drawdown of equity; percent of the peak it fell from |
| `ctx.strategy.margin_liquidation_price` | Price that would liquidate the position; `None` when flat |
| `ctx.strategy.max_contracts_held_all`, `ctx.strategy.max_contracts_held_long`, `ctx.strategy.max_contracts_held_short` | Most contracts held at once |

## The original order calls

`ctx.entry`, `ctx.close` and `ctx.cancel` keep working, on the same broker:

| Call | Effect |
| --- | --- |
| `ctx.entry("long" \| "short", quantity=1.0, *, stop=None, target=None, comment="")` | A market `entry` with the id `"long"` or `"short"` and `quantity`, which reverses an opposite position. `stop` and `target` are protective levels: `stop` below the close for a long and above it for a short, `target` the other way round |
| `ctx.close(comment="")` | `close_all` |
| `ctx.cancel()` | Withdraws the original-API `entry` orders still waiting on this bar (the `"long"` and `"short"` ones) and drops their protective levels; a close can't be withdrawn. Returns whether an entry was waiting |

The last of these calls on a bar still wins: each cancels the entry an
earlier one left waiting on the same bar. The stop and target are not
orders. After the entry fills, `ctx.position_stop` and
`ctx.position_target` return them (`None` when not given or when flat), and
live activations send them with the entry signal, which the execution engine
protects with venue-held stop-loss and take-profit orders. A strategy that
wants the simulator to exit on them places an `exit` bracket:

```python
ctx.strategy.exit("Protect", "long", stop=stop, limit=target)
```

**Changes from the original simulator.** Strategies written for it run
unchanged, but some results differ, because the broker now follows
TradingView's rules:

- `entry` in the direction already held is ignored under the default
  `pyramiding` instead of resizing the position to `quantity`.
- An entry the account can't pay the margin for is not opened (before, the
  order was "rejected"); `rejected_orders` is gone.
- `orders` lists the orders still waiting after the last bar, as for Pine,
  instead of every order with its outcome.
- `fills` carry an `effect` of `entry`, `exit` or `reversal` per broker
  fill: a reversal is an exit fill followed by an opening `reversal` fill.
- `metrics.net_profit` is the profit of closed trades; open profit is in
  `final_equity`. `max_drawdown_pct` is the Report's.

## Backtesting and the Strategy Report

In the terminal, open **Strategy**, pick a built-in, plugin or own strategy,
adjust the inputs and the properties, and press **Run backtest**. The panel
shows the metrics, the equity curve and the trade list; **Show on chart**
draws fill arrows and exit labels. **Add to chart** puts the strategy on the
active chart instead, where it reruns with the chart like an indicator. The
same run is `POST /v1/scripts/{script_id}/run` (see
[Properties](#properties)).

Every strategy result, whatever the language, carries:

- `strategy`: the **Strategy Report** contract, `{report, fills, pending}`
  (`StrategyReportOutput` in
  `joseph-terminal/packages/contracts/schemas/strategy-report.schema.json`).
  `report` has every tab of TradingView's Strategy Tester: Overview with
  the equity, drawdown and buy-and-hold series, Performance and Trades
  analysis for all, long and short trades, the risk and performance ratios,
  the List of trades and Properties, plus `monte_carlo`: the permutation
  analytics of the closed trades' order (the equity fan-chart bands, the
  final-equity and max-drawdown distributions and the risk of ruin) and
  `rolling`: the rolling windows of consecutive closed trades and of
  consecutive bars over the equity curve, each window's net profit, win
  rate, Sharpe and Sortino; and `seasonality`: the realized profit and
  loss by month, year and weekday, and the entry grid of profit and loss
  by entry hour and weekday — Joseph extensions beyond TradingView that
  are `null` without enough data. `outcomes` carries the VaR and CVaR of
  the trades' and the equity's returns, the pain and ulcer indexes and
  the time in market, also Joseph extensions. `benchmark` carries the
  comparison equity of the run's benchmark symbol — its closes
  normalized to the initial capital — with the beta, the alpha and the
  information ratio of the two return populations, `null` when the run
  names no benchmark. `fills` are the broker's fills (bar,
  time, price, signed quantity, order id, comment, exit leg, commission)
  and `pending` the orders still waiting. The
  [`joseph-backtest` README](../../crates/backtest/README.md#strategy-report)
  lists each field and formula.
- `fills`: time, side, quantity, price, fee and `effect` of each fill;
- `trades`: closed trades, then open ones (direction, times, quantity,
  prices, fees, profit and return);
- `orders`: market orders waiting after the last bar;
- `position_size` and `equity_curve`;
- `metrics`: the Report's headline numbers by field name (`net_profit`,
  `max_drawdown`, `max_drawdown_pct`, `profit_factor`, `sharpe`, …) plus
  `initial_equity`, `final_equity`, `return_pct`, `fill_count`, `fees`,
  `trade_count`, `win_rate_pct` and `unfilled_intents`.

### The Strategy Report panel

The **Strategy Report** (bottom panel) is TradingView's Strategy Tester for
every strategy, in any language: the strategies on the active chart and the
Strategy panel's backtest. It reads the result's `strategy` (Pine results
still carry the same value in `pine.strategy` too).


| Tab | Contents |
| --- | --- |
| Overview | Total P&L, max equity drawdown, total trades, percent profitable, profit factor and the equity chart |
| Performance | Net, gross profit and loss, commission, buy & hold, max run-up and drawdown, max contracts, open P&L and trades, outperformance; All, Long and Short |
| Trades analysis | Counts, percent profitable, average and largest trades, bars in trades; All, Long and Short |
| Risk/performance ratios | Sharpe, Sortino, profit factor, CAGR, account size required, run-ups and drawdowns, margin used, margin calls and liquidations |
| List of trades | Entry and exit rows with signal, date, price, contracts, profit, cumulative profit, run-up and drawdown; sortable, and a click shows the bar on the chart |
| Properties | Trading and backtesting range, symbol, inputs and the properties the run used |
| Monte Carlo | Joseph extension beyond TradingView: the fan chart of the closed trades' permutation — the equity's P5, median and P95 after each trade, the risk of ruin and the final-equity and max-drawdown distributions; a note instead without closed trades |
| Rolling windows | Joseph extension beyond TradingView: the windows of consecutive closed trades and of consecutive bars over the equity curve, charted as Sharpe, Sortino, win rate or net profit; a note instead without enough data |
| Seasonality | Joseph extension beyond TradingView: the realized profit and loss by month and year as a calendar heatmap, by weekday as bars, and the entry grid of profit and loss by entry hour and weekday; a note instead without closed trades |
| Trade outcomes | Joseph extension beyond TradingView: the VaR and CVaR tiles of the trades' and the equity's returns, the recovery factor, the pain and ulcer indexes, the closed trades' duration histogram, the MAE/MFE scatter and the time in market over the equity curve |
| Benchmark comparison | Joseph extension beyond TradingView: the beta, the alpha and the information ratio tiles of the strategy's and the benchmark symbol's returns, and the strategy's equity overlaid on the benchmark's normalized to the initial capital; a note instead when the run names no benchmark |

The metrics show in the account currency, as percentages or both, and the
List of trades and the metrics export as CSV (the trades with TradingView's
columns, as `joseph_backtest::trades_csv` writes them). The equity chart
draws equity, buy and hold and drawdown in money or percent, on a linear or
log scale; dragging zooms to a range and shows its P&L, drawdown and trades,
and a click shows that bar on the price chart. The Monte Carlo section
permutes the closed trades' order with a fixed seed and fans the equity's
P5, median and P95 out per trade, with the risk of ruin and the
final-equity and max-drawdown distributions. The Rolling windows section
charts the windows of consecutive trades and of consecutive bars over
the equity curve as the selected metric — Sharpe, Sortino, win rate or
net profit. The Seasonality section charts when the run made and lost
its money: the monthly calendar heatmap, the weekday bars and the entry
grid of profit and loss by entry hour and weekday. The Trade outcomes
section tiles the VaR and CVaR of the trades' and the equity's returns,
the recovery factor, the pain and the ulcer indexes, and charts the
closed trades' durations, the MAE/MFE scatter and the time in market.
The Benchmark comparison section tiles the beta, the alpha and the
information ratio of the strategy's and the benchmark symbol's returns
and overlays the two equity curves, the benchmark's normalized to the
run's initial capital.
The formulas are in the [`joseph-backtest` README](../../crates/backtest/README.md#strategy-report).

**Strategy Properties.** *Strategy properties* edits what a run passes as
`strategy_properties`: initial capital, base currency, order size and type,
pyramiding, commission type and value, slippage in ticks, margin for long
and short positions, *After order is filled* (`calc_on_order_fills`), *On
every tick* (`calc_on_every_tick`), *Use bar magnifier*, *On bar close*
(`process_orders_on_close`) and a backtest date range, which becomes the
run's `from_ms` and `to_ms` (the strategy runs on the bars inside it only).
Runs always fill on the symbol's standard OHLC bars. Every field starts at
the value the strategy runs with, its `strategy()` declaration unless
changed, and only the changed fields are sent. A strategy on a chart saves
them in the workspace with its study (`StudyState.strategy`), so they
survive reloads and travel with exported workspaces; studies with different
properties run in separate batches. The Strategy panel's backtest keeps
them per strategy in the browser. Python and Rust strategies accept the
same fields (*After order is filled*, *On every tick*, *Use bar magnifier*
and a base currency other than the symbol's); the host supplies the
magnifier's intrabar feed and the currency rates when they are declared
(see [What is not supported yet](#what-is-not-supported-yet)).

**Execution marks.** Each strategy on a chart draws its fills as their own
chart layer: buys below their price pointing up, sells above pointing down,
labelled with the signal (the order's comment, else its id) and the signed
quantity. Entries take the long or short colour and exits the exit colour; a
reversal is one arrow with the total quantity and both signals. The
dialog's *Style* turns the marks, signal labels and quantities on and off
and sets the colours.

In DEMO mode a generic *SMA Cross (sample)* strategy runs in the browser on
DEMO candles through a small TypeScript stand-in for the broker and returns
the same report, so the report, the properties and the marks can be tried
without a server. Its numbers are DEMO data.

## Keeping runs in the backtest history

A strategy run can keep itself in the tenant's backtest history, so a
backtest stays readable after its result is gone. Add `persist: true` to
the run request (`POST /v1/scripts/{script_id}/run`); the answer then
carries the `run_id` it was kept under:

```http
POST /v1/scripts/my-strategy/run
{"instrument_id": "binance:perp:BTCUSDT", "tf": "1h", "limit": 500,
 "persist": true}
```

Persistence is strategies only (an indicator or filter that asks for it is
refused with 422), and the service must have a database configured; both
Market services keep the runs in the same `backtest_runs` table, and every
language (Python, Rust and Pine) keeps its runs the same way. The stored
row is immutable: the request's shape (script, version, language,
instrument, timeframe and range), the resolved settings (limit, initial
equity, commission, slippage and the `strategy()` properties), the resolved
inputs, the run's Summary and the Strategy Report snapshot.

A batch run takes the same flag: `persist: true` on
`POST /v1/scripts/run-batch` keeps every strategy study it runs, each under
its own `run_id`, while a study that is not a strategy refuses persistence
on its own. The same endpoint drives parameter sensitivity: send the same
script once per grid point with different inputs. The Strategy panel's
*Parameter sweep* builds such a grid from two declared inputs, runs it as
one batch fetch and tiles net profit, Sharpe and max drawdown per parameter
pair; *Keep runs in history* turns the flag on.

Read the history back with:

| Route | Answer |
| --- | --- |
| `GET /v1/backtests` | `BacktestRunList`: the tenant's runs, newest first (`run_id`, script, version, language, instrument, timeframe, range, creation time and the Summary) |
| `GET /v1/backtests/{run_id}` | `BacktestRun`: the row plus its settings, inputs and Strategy Report |
| `DELETE /v1/backtests/{run_id}` | 204; the row is gone, and reading it again is a 404 |

Runs stay within their tenant: another tenant's list never shows them, and
reading or deleting one it does not own is a 404. The Strategy panel's
*History* tab is the terminal's reader of these routes: it lists the runs,
opens a stored report in the Strategy Report, deletes a run and compares up
to four side by side.

## How the host checks a run

A strategy runs where its code runs: built-in and plugin strategies in the
Market service's Python worker, your own strategies in the isolated runner,
Rust strategies in the Wasm sandbox. It drives the broker there, so it can
read its position on every bar. The host does not trust that copy. The run
reports its declared properties, the tape of every order call with the bar
it was placed on, the fills it saw and its protective levels. The host then:

1. checks the tape (bars in order, calls on the bar's close, ids, comments
   and numbers within bounds) and resolves the properties itself;
2. replays the tape on its own broker over its own bars;
3. refuses the run (422) when the fills differ from the ones the script saw;
4. builds the Report and every result field from its own broker.

A script therefore cannot fake a fill: all it decides is which orders to
place. Both Market services run the same Rust code for this, so they return
the same result.

## From backtest to signals and orders

A strategy never sends orders itself. **Activate** it, and the market engine
evaluates it on every newly closed bar and turns the market orders waiting
after that bar into **signals**:

| Waiting order | Signal |
| --- | --- |
| `entry` or `order` going long or short (and `ctx.entry(...)`) | `ENTRY_CONFIRMED` with direction, the bar's close as the entry, and the protective stop and target |
| `close` or `close_all` (and `ctx.close()`) | `POSITION_EXITED` |
| an entry against the position | both |

Limit and stop orders and `exit` brackets stay in the Report: activations
forward market orders. `position_size` comes from the broker's fills.

```http
POST /v1/strategy-activations
{"script_id": "builtin:ema-trend-long", "instrument_ids": ["binance:perp:BTCUSDT"],
 "tf": "1h", "inputs": {}, "mode": "PAPER", "channels": ["UI"],
 "history_bars": 500}
```

| Field | Meaning |
| --- | --- |
| `script_id`, `version` | A built-in, plugin or own strategy. Own scripts are pinned to `version` (the latest when omitted); catalog scripts are pinned to their installed source hash |
| `instrument_ids` | One to twenty instruments, evaluated independently |
| `tf`, `history_bars` | Signal timeframe; closed bars per evaluation (50–2,000), enough for the warm-up |
| `mode` | `ALERT_ONLY` (notify only), `PAPER` or `SHADOW` (forwarded to the execution engine). `AUTO_LIVE` is refused here (`TRADE_MODE_DISABLED`); live trading goes through an execution-engine deployment with consent |
| `channels` | Notification channels |

Pause, resume and delete with `POST /v1/strategy-activations/{id}/pause`,
`.../resume` and `DELETE /v1/strategy-activations/{id}`. The Strategy panel
does the same and lists recent signals.

Behaviour you can rely on:

- **No replay.** Each instrument keeps a checkpoint. Activating, resuming or
  restarting the engine never emits signals for bars that closed earlier.
  Bars older than twice the timeframe (at least 120 s) are skipped.
- **No duplicates.** A signal is keyed by tenant, activation, source hash,
  instrument, bar, kind and direction.
- **Pinned code.** The execution engine sees `strategy_version_id` =
  `<script>:v<version>` for own scripts and
  `builtin:<id>:v<first 12 hash characters>` for catalog scripts. Create
  deployments for that exact id. If an installed built-in or plugin changes,
  its activation stops with a visible error and must be re-created.
- **Own scripts need the runner.** Built-in and plugin strategies run without
  Docker; your own strategies need the isolated runtime enabled. The runner
  image ships the broker emulator (`joseph_backtest`); rebuild it after an
  upgrade (`make script-runner`), or strategy runs fail with "the strategy
  did not report its orders".

The execution engine turns a forwarded `ENTRY_CONFIRMED` signal into an order
only for an enabled deployment of that exact strategy version, after the
risk gateway approves it. LIVE additionally needs the global live gate, an
armed account and your step-up consent
([LIVE enablement](../OPERATIONS.md#live-enablement)).

## What is not supported yet

The four formerly Pine-only strategy properties are now accepted for SDK
runs: `calc_on_order_fills` takes effect, and the host attaches the
lower-timeframe intrabar feed for `use_bar_magnifier` and the run's currency
rates for `currency` when they are declared. Still missing: a per-tick driver
for `calc_on_every_tick` (work package C-WP17) — the property is accepted but
does nothing on its own yet.

Sessions for the intraday risk rules (`max_intraday_loss`,
`max_intraday_filled_orders`, `max_cons_loss_days`) start at each new
day of the instrument's time zone on intraday timeframes — the same day
boundaries Pine strategies use — and on every bar of daily and longer
ones. The zone comes from the instrument's session calendar; an
instrument without one (a market that trades around the clock, or an
unknown calendar) stays on UTC.

Migration note: this changed from UTC day boundaries, so an existing SDK
strategy whose bars straddle the exchange's midnight can see its
intraday risk rules reset at a different bar than before — most often
one more (or one fewer) fill per session. A run on a 24x7 instrument is
unaffected.

## Checklist

- [ ] One class, inherits `joseph_script.Strategy`, implements `on_bar(self, ctx)`.
- [ ] Decisions use only the current bar and earlier bars.
- [ ] Every parameter is an `Input`; the account settings are `PROPERTIES`.
- [ ] Entries use ids, and `pyramiding` says how many may stack.
- [ ] Exits are `exit` brackets or `close` calls the backtest can fill.
- [ ] Plots show what the rules use, so a backtest can be checked visually.
- [ ] Backtested with realistic commission and slippage before activation.
