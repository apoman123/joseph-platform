# joseph-backtest

Joseph's strategy backtester: a broker emulator that fills orders by
TradingView's strategy rules, and the Strategy Report computed from its
trades. It is a pure library. It does no I/O, reads no clock and starts no
threads. It builds on the workspace toolchain, on Rust 1.88 and for
`wasm32-unknown-unknown`, so Wasm script guests can link it.

It is ported from OpenTern's `crates/engine` (`broker.rs`, `report.rs`) and
`docs/metrics.md` at commit `3b1e4d7c026f587837fbf769f6d52d188d778bd6` (MIT,
Copyright (c) 2026 Ahaan Shah). Each file's header and module doc name the
OpenTern source and what changed; [`NOTICE`](../../NOTICE) carries the
attribution. "TradingView" and "Pine Script" are trademarks of TradingView,
Inc.; this crate is not affiliated with it.

- [Consumers](#consumers)
- [API](#api)
- [Fill rules](#fill-rules)
- [Assumptions](#assumptions)
- [Strategy Report](#strategy-report)
- [Changes from OpenTern](#changes-from-opentern)
- [Tests and provenance](#tests-and-provenance)
- [Wiring the consumers](#wiring-the-consumers)

## Consumers

Every strategy host shares one emulator, so a strategy fills the same way wherever it
runs:

| Host | How it calls the crate |
| --- | --- |
| Pine engine (`crates/pine`), `strategy.*` built-ins | Drives the low-level loop itself, because it owns the script's state rollback: `open_bar`/`close_bar`, or the fill-group loop with `calc_on_order_fills` and on live bars. `strategy.entry` and the other calls map one to one onto [`Command`]; the `strategy.*` variables read [`Broker`] fields and readers. |
| Rust script SDK (`crates/script-sdk`) | A Wasm guest drives a [`ScriptSession`] (a [`Session`] plus the protective levels of its entries) bar by bar: `ctx.strategy()` calls become [`Command`]s, and the run reports a [`Backtest`] record (declared properties, the [`Tape`], the fills seen, the protective levels). |
| Python script SDK (`joseph_script`, the worker) | The same, through the `joseph_backtest` PyO3 binding (`crates/backtest-py`): `ctx.strategy.*` calls send `Command` JSON to a binding `Session`. |
| Rust and Python Market services (`crates/market-engine`, `joseph-market-engine`) | Verify an SDK strategy's record with [`verify_run`] (Rust) or `joseph_backtest.verify` ([`verify_json`]): the host resolves the properties, replays the tape over its own bars with [`replay`], refuses fills that differ, and keeps its own [`StrategyReport`] and [`Summary`], so it never trusts a guest's balances. The Pine host builds the same two from its broker. |

## API

Everything is `f64` analysis arithmetic, because it reproduces TradingView's
floating-point fills. Nothing here is on an order path; live orders stay
`Decimal` in Execution. Every public type is `serde`-serializable. Times are
UTC epoch milliseconds in `*_time_ms` fields.

### Properties

[`Props`] holds the `strategy(...)` arguments, with TradingView's defaults:
1,000,000 of capital, 1 contract, margin 100% (v6), FIFO and no costs.

- `Props::from_json(args, mintick, min_qty)` reads Pine-style arguments
  (`default_qty_type`, `commission_type`, `backtest_fill_limits_assumption`,
  `pine_version` and the rest). `pine_version` 5 selects margin 0 and
  absolute exit levels.
- `to_json` is its inverse, `diff_json` gives a Properties dialog's
  overrides, and `merge_json` applies them.
- `validate` rejects values the emulator cannot run with.
- `min_qty_for(kind)` gives `syminfo.mincontract`: 1 for stocks, futures and
  indices, fractional for crypto and forex. Pass the venue's real lot step
  when you know it.

### A whole run

```rust
use joseph_backtest::{run, BarInput, Command, Direction, EntryArgs, ExitArgs, Props, Report};

let bars: Vec<BarInput> = candles.iter().copied().map(Into::into).collect();
let ran = run(Props::default(), &bars, |ctx| {
    if ctx.index() == 10 {
        ctx.send(Command::Entry(EntryArgs::new("Long", Direction::Long)));
        ctx.send(Command::Exit(ExitArgs::new("Bracket", "Long").profit(500.0).loss(250.0)));
    }
});
let report = Report::new(&ran.broker, &candles);
```

- [`BarInput`] carries the bar and what the host knows about it: lower
  timeframe bars for the bar magnifier (`intrabar`), whether a session
  starts (`new_session`), and the currency rate (`fx_rate`).
- The script runs on each bar's close. With `calc_on_order_fills` it also
  runs after each group of fills; [`Ctx::stage`] says which.
- [`Ctx::send`] applies a [`Command`] and records it on the run's [`Tape`].
  `replay(props, bars, &tape)` reproduces the run exactly.

### Script calls

[`Command`] has one variant for each `strategy.*` call: `Entry`, `Order`,
`Exit`, `Close`, `CloseAll`, `Cancel`, `CancelAll`, and `Risk` (with a
[`RiskRule`]). The argument structs ([`EntryArgs`], [`ExitArgs`],
[`CloseArgs`], [`CloseAllArgs`]) have builder methods. `Broker::apply` runs
one command. The same rules hold for every host:

- A given quantity that is not above zero, or NaN, orders nothing.
- An empty comment becomes the id.
- `close` is ignored when no entry of that id is open, and `close_all` when
  the strategy is flat.
- An exit with no target, stop or trailing stop is ignored.
- An exit placed again keeps its trailing stop's progress.
- Everything is ignored while a risk rule halts trading.
- `when` of false places nothing, `disable_alert` silences one order's fill
  alerts, and `alert_message`, `alert_profit`, `alert_loss` and
  `alert_trailing` choose the message a fill renders (the latest placement
  of an order wins).

The [`alerts`] module renders those alerts for the Python worker and the Rust
script SDK: every fill of a non-disabled order becomes one alert whose
message renders the strategy's template (TradingView's default when none is
declared) with the `{{strategy.*}}` placeholders. A reversal raises one
alert for both of its legs; a fill a risk rule forced renders the order's
template. The Pine engine keeps its own copy of the logic because its
alerts also carry bar-forming state and plot placeholders.

On the wire the enums are externally tagged, for example
`{"entry": {"id": "L", "direction": "long"}}`, `"cancel_all"` and
`{"risk": {"max_drawdown": {"limit": {"value": 5, "percent": true}}}}`.
Joseph's `serde_json` enables `arbitrary_precision`, and internally tagged
enums can't read numbers back under it.

### A session the host drives

A script SDK can't hand `run` a closure: its own loop runs the script. A
[`Session`] is the same loop turned inside out, and `run` and `replay`
drive one too, so every host fills through the same steps and records the
same [`Tape`]:

```text
for each bar i:
    session.begin_bar(i, &input)          // fills up to the script's run
    while let Some(stage) = session.next_stage():
        run the script; session.send(command) for each call
let run = session.finish()
```

A live host drives the forming bar the same way — the host's intrabar
feed for `calc_on_every_tick`: `Session::begin_forming` and
`Session::update_forming` walk each snapshot of the bar, resuming the
broker's walk from the previous one so orders fill once and only on what
is new, and running the script on every update only with the property.
A confirmed update closes the bar like a historical one and commits it;
the tape — the replayable record over closed bars — holds none of the
forming bar's executions. `tests/forming_bars.rs` holds the vectors.

### What a run returns

[`StrategyReport`] is the Strategy Report contract every strategy result
carries as `strategy`: the [`Report`], the broker's fills and the orders
still waiting. [`summarize`] derives the other result fields as a
[`Summary`]: `fills` (side, quantity, price, the fill's commission as
`fee`, and `entry`, `exit` or `reversal`), `trades` (closed, then open),
`orders` (market orders waiting after the last closed bar, which strategy
activations turn into signals, with an SDK entry's protective levels),
`position_size`, `equity_curve` and `metrics` (the report's top level and
All tab by field name, plus `initial_equity`, `final_equity`,
`return_pct`, `fill_count`, `fees`, `trade_count`, `win_rate_pct` and
`unfilled_intents`). The Pine host and both Market services call these, so
a Pine strategy and an SDK strategy with the same orders return the same
result.

### SDK strategies

The `script` module holds the rules Python and Rust strategies share with
their hosts:

- [`script_props`] resolves a run's properties: the SDK defaults
  (TradingView's, with 10,000 of capital), the strategy's declared
  properties, the run's older settings, then its `strategy_properties`.
  Unknown names are refused; the formerly Pine-only `calc_on_order_fills`,
  `calc_on_every_tick`, `use_bar_magnifier` and `currency` are accepted
  for SDK runs (C-WP17).
- [`new_sessions`] marks session starts: each UTC day intraday, every bar
  on daily and longer timeframes.
- [`target_commands`] maps the SDKs' original `entry(side, quantity)` and
  `close()` onto an entry named after the side and `close_all`, cancelling
  the entry an earlier call left on the same bar.
- [`check_command`] bounds ids (1 to 64 characters), comments (120),
  quantities, prices and tick distances.
- [`ScriptSession`] is the guest's session; it returns the [`Backtest`]
  record. [`verify_run`] (and [`verify_json`]) is the host's check: tape
  order and bounds, at most 64 commands per bar and 100,000 per run, a
  replay over the host's bars, and the same fills as the script saw.

### The low-level loop

For hosts that run the script themselves, as the Pine engine does:

```text
for each bar i:
    broker.set_fx_rate(rate)              // optional; 1 by default
    if a session starts: broker.new_day()
    if calc_on_order_fills:
        broker.begin_fill_bar(i, &bar)    // or begin_fill_bar_magnified
        while broker.next_bar_fill_group() { run the script }
        run the script (closing calculation)
        broker.begin_close_fills()
        while broker.next_bar_fill_group() {}
        broker.finish_fill_bar(&bar)
    else:
        broker.open_bar(i, &bar)          // or open_bar_magnified
        run the script
        broker.close_bar(&bar)
```

On a live bar the host keeps the broker of the last confirmed bar. Each
update starts from a clone of it. With `calc_on_every_tick` or
`calc_on_order_fills`, the update calls
`resume_fill_bar(&previous_update, &previous_snapshot, &snapshot)` first, so
the path only covers what is new: a new high, a new low, the new close.
`tests/live_bars.rs` shows the whole host side; a driven session walks a
forming bar the same way through `Session::begin_forming` and
`Session::update_forming` (see "A session the host drives").

### Reading the broker

- **Position and money:** `position_size`, `position_avg_price`,
  `open_profit`, `equity_at`, `net_profit`, `commission_paid`,
  `liquidation_price`, `capital_held` and `default_qty`.
- **Currency:** `convert_to_account` and `convert_to_symbol`.
- **Trade statistics:** `gross_profit`, `gross_loss`, `avg_trade` and its
  variants, `max_contracts_held_*` and `position_entry_name`.
- **Ledger:** `lots` (open trades), `trades` (closed trades), `fills` (chart
  marks; a reversal's opening fill links to its closing one through
  `reversal_close`; each fill names the `kind` of order that made it,
  `None` for a margin call or a risk rule's close, and an exit's `leg`:
  target, stop or trailing stop, and the commission it was charged) and
  `pending`.
- **Risk:** `risk.halts` lists the rule behind each halt ([`RiskHalt`]),
  so a host can raise that rule's `alert_message`.
- **Per bar:** `equity`, `equity_hi`, `equity_lo` and `position`.
- **Running extremes:** `max_drawdown`, `max_runup`, their percentages, and
  `margin_calls`.
- **Per open trade:** [`Lot`] gives `profit`, `profit_percent` and its
  run-up and drawdown.
- **Per closed trade:** [`Trade`] gives `profit_pct`, `runup_pct`,
  `drawdown_pct` and `bars`.

## Fill rules

These are TradingView's broker-emulator rules
([Pine strategies docs](https://www.tradingview.com/pine-script-docs/concepts/strategies/)).
The tests named after each rule hold them.

- **When orders fill.** An order placed on a bar's close fills on the next
  bar. Market orders fill at its open.
- **Fill on bar close.** With `process_orders_on_close`, market orders fill
  at the same close. `strategy.close(immediately = true)` does that for one
  close.
- **The intrabar path.** Stops, limits and exits fill along the path open →
  the nearer of high and low → the other → close. On a tie the high comes
  first.
  - A level the open has already passed fills at the open (a gap): better
    for a limit, worse for a stop.
  - When several orders trigger in one segment, the one nearest the
    segment's start fills first.
- **Order types.** Market, limit, stop and stop-limit. A stop-limit becomes
  a limit once its stop trades, and it stays armed when placed again
  unchanged.
- **Slippage.** `slippage` ticks × `mintick` against market and stop fills,
  exit stops and trailing stops included. Limits and targets fill at their
  price or better.
- **Fill-limits assumption.** With `backtest_fill_limits_assumption`, price
  must trade that many ticks past a limit before it fills, at the limit
  price.
- **Entries.**
  - `strategy.entry` against the position reverses it: it closes everything
    and opens the new side in one fill group.
  - `strategy.order` nets against the position and opens the rest.
  - `pyramiding` is the most same-direction entries; 0 and 1 both mean one.
    `strategy.order` ignores it.
  - An entry that triggers but is turned away (by pyramiding or margin) is
    used up.
- **Exits.**
  - `strategy.exit` is a bracket: `limit` or `profit` (ticks), `stop` or
    `loss` (ticks), and a trailing stop.
  - Given both an absolute and a relative level, Pine v6 uses the one price
    reaches first, and v5 the absolute one.
  - `qty_percent` is of the size entered, so two 50% exits close it all. An
    explicit `qty` wins.
  - Exits close FIFO under `close_entries_rule = "FIFO"`, whichever entry
    they name. Under `"ANY"` they close the entry named in `from_entry`.
- **Trailing stops.** A trailing stop activates when price reaches
  `trail_price`, or `trail_points` ticks into profit; given both, the nearer
  level wins. It then follows the best price by `trail_offset` ticks.
- **OCA groups.** When an order in the group fills, `cancel` cancels the
  others and `reduce` lowers their quantity by the filled amount. `none`
  leaves them alone.
- **Sizing.**
  - Fixed, cash, or percent of equity.
  - An order without a quantity is sized when placed, at that bar's close
    (during fill callbacks, at the path price).
  - Cash and equity sizes round down to `min_qty`.
  - Percent of equity leaves room for the entry commission, per commission
    type.
- **Commission.** Charged on every fill: a percent of value, cash per
  contract, or cash per order.
- **Margin.**
  - An entry whose margin (quantity × price × margin%) is more than the
    available funds is not opened.
  - Margin calls are checked at each point of the path, after the orders
    price passed on the way. When the available funds go negative,
    `trunc(funds / margin% / price)` × 4 is liquidated at that price
    ("Margin call").
  - Margin 0 (Pine v5's default) never checks.
- **Risk rules.** They are checked at the open, at each path point and at
  the close. After a fill group they are checked again, and between a
  reversal's two legs.
  - `max_drawdown` (from peak equity) and `max_cons_loss_days` cancel the
    pending orders, close the position ("Risk management") and stop trading
    for good.
  - `max_intraday_loss` (from the session's peak equity) and
    `max_intraday_filled_orders` do the same until the next session.
  - `max_position_size` trims entries.
  - `allow_entry_in` turns an entry the other way into a close.
- **Fills on the same tick.** With `calc_on_order_fills`, orders at one
  tick fill as one group before the script runs again. Orders the script
  sends from a fill can't fill at that same tick, with two exceptions.
  Orders carried into a bar fill before its open tick, so orders sent from
  those fills get the open tick. `immediately` closes fill on their own
  tick. Fills made at the close don't run the script again; it sees them on
  the next bar.

## Assumptions

Each assumption is a choice the emulator makes where TradingView's data or
documentation leaves a gap:

- **No ticks inside the path.** Only the four OHLC points are traded, as on
  TradingView with the bar magnifier off.
- **Bar magnifier.** With `use_bar_magnifier`, the host supplies the lower
  timeframe bars in `BarInput::intrabar` (TradingView uses, for example,
  60 minutes for 1D and 30 minutes for 4h).
  - Each lower bar follows the four-point rule, and the jump from one lower
    bar's close to the next one's open is a gap: price is not assumed to
    trade in between.
  - Market orders still fill at the chart bar's open, and run-up and
    drawdown use the chart bar's high and low.
- **Sessions.** `new_session` (or `new_day`) is the host's call. On
  timeframes above one day, TradingView treats every bar as a session.
- **Currency.**
  - The account currency is `Props::currency`; `None` means the symbol's
    own. The host passes the rate as `BarInput::fx_rate`: account currency
    per unit of the symbol's, from the previous daily close of the pair, as
    TradingView takes it. The same currency means 1.
  - Profit, open profit, percent commission, margin, cash sizing and equity
    convert at the rate in effect at each fill or mark.
  - Commission given as cash is already in the account currency.
- **Equity.** Equity is initial capital, plus net profit, plus open profit,
  marked at the close. Open profit excludes the entry commission until the
  trade closes. The headline drawdown counts the entry commission.
- **Strategy.close under FIFO.** `strategy.close(id)` closes as many
  contracts as the entry has open, oldest entries first, unless the rule is
  `"ANY"`. This is OpenTern's reading and is unverified against
  TradingView.
- **Exit legs.** When several legs of one exit trigger in one segment, the
  one nearest the segment's start wins.

## Strategy Report

[`Report::new(&broker, &bars)`] computes every tab, or
[`Report::with_context`] with the symbol, timeframe and inputs for the
Properties tab. A metric with nothing to divide by is `None`.

| Tab | Fields |
| --- | --- |
| Overview | `all.net_profit(_pct)`, `max_drawdown_intrabar(_pct)`, `all.total_trades`, `all.percent_profitable`, `all.profit_factor`, and the `equity` series (equity with its intrabar low and high, drawdown in money and percent, buy-and-hold equity, position) |
| Performance (`all`, `long`, `short`) | net, gross profit and gross loss (money and % of capital), commission, `max_contracts`, `open_pnl`, `open_trades`; plus `buy_hold_pnl(_pct)`, `outperformance`, `max_runup(_intrabar)`, `max_drawdown(_intrabar)` |
| Trades analysis (`all`, `long`, `short`) | `total_trades`, `winners`, `losers`, `even`, `percent_profitable`, `avg_trade(_pct)`, `avg_win(_pct)`, `avg_loss(_pct)`, `win_loss_ratio`, `largest_win(_pct, _pct_of_gross)`, `largest_loss(_pct, _pct_of_gross)`, `avg_bars`, `avg_bars_win`, `avg_bars_loss` |
| Risk/performance ratios | `sharpe`, `sortino`, `profit_factor`, `cagr`, return on initial capital (`all.net_profit_pct`), `account_size_required`, `return_on_account_size`, `net_profit_pct_of_largest_loss`, `avg_margin_used`, `max_margin_used`, `margin_efficiency`, `margin_calls`, `liquidated_volume`, `largest_liquidated_volume`, `avg_drawdown(_bars)`, `avg_runup(_bars)`, `return_of_max_drawdown` |
| List of trades | `trades`: closed trades, then open ones marked at the last close. Each row has its number, side, quantity, entry and exit (id, signal, bar, time, price), profit and profit %, cumulative profit and its %, and run-up and drawdown with their %. [`trades_csv`] writes TradingView's columns, two rows per trade, and neutralizes cells that look like spreadsheet formulas. |
| Properties | `properties`: the symbol, timeframe, bar range, trading range, inputs and `Props` |
| Monte Carlo (beyond TradingView) | `monte_carlo`: the permutation analytics of the closed trades' order — the equity fan-chart bands, the final-equity and max-drawdown distributions and the risk of ruin. `None` when the run has no closed trades. |
| Rolling windows (beyond TradingView) | `rolling`: the windows of consecutive closed trades and the windows of consecutive bars over the equity curve — each window's net profit, win rate, Sharpe and Sortino. `None` when the run has too little data for both windows. |
| Seasonality (beyond TradingView) | `seasonality`: the realized profit and loss by month, year and weekday (bucketed on the trades' exit time), and the entry grid of profit and loss by entry hour and weekday. `None` without closed trades. |
| Trade outcomes (beyond TradingView) | `outcomes`: the VaR and CVaR of the trades' and the equity's returns at 95 percent, the pain and ulcer indexes of the equity curve's drawdowns, and the time in market. `None` without bars. |
| Benchmark comparison (beyond TradingView) | `benchmark`: the comparison equity of the run's benchmark symbol — its closes normalized to the initial capital, one point per bar — plus the beta, the alpha and the information ratio of the strategy's and the benchmark's returns. `None` when the run names no benchmark. |

### Formulas

These come from OpenTern's `docs/metrics.md`, checked against
TradingView's published Strategy Report documentation where it states a
formula. Money is in the account currency.

- **Profit and loss.**
  - Net profit is the sum of closed trades' profit after commission.
  - Gross profit and gross loss are the sums of winning and losing trades.
  - Profit factor is gross profit / gross loss.
  - Trade profit % is net profit / entry value (quantity × entry price).
- **Sharpe** is (mean monthly return − rf/12) / the population σ of monthly
  returns; **Sortino** divides by the downside deviation below rf/12
  instead. TradingView's published formulas are SR = (MR − RFR) / SD and
  SR = (MR − RFR) / DD, both over the monthly returns with the population
  σ and the downside deviation taken over all of them, and the risk-free
  rate converted to a monthly rate. rf is `risk_free_rate` (2% by
  default), and months are UTC calendar months of the close equity.
- **CAGR** is (final equity / capital)^(365 / days) − 1.
- **Buy and hold** is capital × (last close / the first position's entry
  price − 1): TradingView's benchmark buys the security when the
  strategy's first position opens. Before any fill the first bar's open
  stands in; the fill price carries the configured slippage.
- **Max equity drawdown (intrabar).** This is the headline figure. It runs
  from the peak of closed-trade equity to a trade's worst point while open,
  entry commission counted, as a % of that peak. OpenTern matched it to a
  TradingView report to the cent (BINANCE:BTCUSDT 1D, 2017 to 2026, 40
  trades). The intrabar run-up is TradingView's mirror image: from the
  trough of closed-trade equity to a trade's best point while open, its
  entry commission counted, as a % of that trough.
- **Close-to-close drawdown and run-up.** These run on the close equity
  curve. A drawdown lasts from a peak until equity regains it. The
  percentages are of the peak or trough each starts from.
- **Margin.**
  - Margin used is |position| × close × margin%, on bars in the market.
  - Account size required is TradingView's published sum: the max margin
    used plus the max intrabar drawdown, with no cap at the initial
    capital.
  - Margin efficiency is net profit / max margin used. TradingView
    publishes no formula for it — it describes "how much profit you make
    for every dollar put up as margin" — so this is our reading.

**TradingView parity, verified.** These were marked "verify"; they now
match TradingView's published documentation:

- Sharpe and Sortino: the published formulas above, with the risk-free
  rate converted to a monthly rate and no annualisation factor.
- The buy-and-hold basis: the first position's entry, not the first bar's
  open (corrected here).
- Account size required: the published sum with no cap (the cap was
  OpenTern's; corrected here).
- The intrabar run-up: the published mirror of the drawdown formula.
- The trailing-stop activation: a stop given `trail_points` activates
  once price moves that many ticks in the strategy's favour from the
  entry, then trails `trail_offset` ticks behind the best price since;
  given both `trail_price` and `trail_points`, the nearer level activates.

**Unverified.** TradingView publishes no formula for these, so the
implementation states its own convention:

- Cash sizing buys `qty_value` of the symbol at the fill price without
  netting a commission out.
- Percent-of-equity sizing with a cash commission: the equity share
  covers the position value plus the whole commission (per contract:
  unit + rate; per order: the flat rate off the cash).

### Monte Carlo

TradingView has no counterpart here. The closed trades' profits are fixed
but their order is unknown, so the [`analytics`] module permutes the order
`DEFAULT_DRAWS` times (1000 by default) with the seeded splitmix64 PRNG
(`DEFAULT_SEED`) and reports [`MonteCarlo`]:

- the equity fan-chart bands (`bands`): P5, median and P95 of the equity
  after each trade, index 0 being the initial capital;
- the final-equity distribution (`final_equity`): min, P5, median, P95
  and max across the draws;
- the max-drawdown distribution (`max_drawdown`), close-to-close on each
  draw's per-trade equity curve;
- the risk of ruin (`risk_of_ruin`): the share of draws whose equity curve
  touches zero or less, the account running out of money.

Percentiles interpolate linearly between the order statistics. The fixed
seed makes the whole analysis reproducible: the same run always permutes
alike, so a stored report and its goldens come out identical. Open
positions are not permuted — their profit is not fixed yet.

### Rolling windows

TradingView has no counterpart here. The [`rolling`] module rolls windows
of consecutive closed trades (`DEFAULT_ROLLING_TRADES`, 30 by default)
and windows of consecutive bars over the equity curve
(`DEFAULT_ROLLING_BARS`, 100 by default), one trade or one bar at a time,
and reports [`Rolling`]:

- each window's net profit: the sum of its trades' profits, or the
  equity's change across the window against the bar before it (the
  initial capital for the first window);
- its win rate: the share of its trades with a positive profit, or of its
  bars up on the bar before;
- its Sharpe and Sortino over the window's returns — the trades' profits
  relative to their entry values, or the close-to-close equity changes —
  at a zero risk-free rate, with the report's population convention.

A series is `None` when the run has less data than its window; the whole
analytics is `None` when both are. The windows slide one position at a
time, so the series show where in the run the strategy earned (or lost)
its money.

### Seasonality

TradingView has no counterpart here. The [`seasonality`] module answers
*when* the run made and lost its money, in UTC:

- the [`SeasonMonth`] and [`SeasonYear`] cells hold the realized profit
  and loss — the net profit, the trade count and the winner count — of
  the trades closed in a UTC month or year, bucketed on the exit time,
  when the profit is realized;
- the [`SeasonWeekday`] cells hold the same for each day of week,
  Sunday first, all seven included;
- the [`SeasonEntryCell`] grid cross-tabs entry time and outcome: the
  profit and loss of the trades opened in one UTC hour of one day of
  week.

[`Seasonality`] is `None` without closed trades.

### Trade outcomes

TradingView has no counterpart here. The [`outcomes`] module measures
the run's tail risk and drawdown pain, and how much of it was spent in
the market:

- the [`RiskTail`] figures: the Value at Risk (the 5th percentile of
  the returns, linearly interpolated like the analytics' distributions)
  and the Conditional Value at Risk (the mean of the returns at or
  below it) of the closed trades' returns — profit over entry value —
  and of the equity curve's close-to-close returns, the first bar
  measured against the initial capital. Bars after a non-positive
  equity carry no return;
- the pain index: the mean drawdown from the equity curve's running
  peak, in currency;
- the ulcer index: the root mean square of the equity curve's
  drawdown percentages;
- the time in market: the share of bars closed with a position,
  percent.

[`Outcomes`] is `None` without bars; its `trade_returns` is `None`
without closed trades. The recovery factor is the report's
`return_of_max_drawdown` (net profit over the max drawdown).

### Benchmark comparison

TradingView has no counterpart here. When a run names a benchmark
symbol, its host fetches the symbol's closes and aligns them one per
bar of the run — the last close at or before each bar, the benchmark's
first close carried forward — and the [`benchmark`] module compares
the two equity curves:

- the comparison equity: the benchmark's closes normalized to the
  run's initial capital, one point per bar;
- the beta: the covariance of the two return populations over the
  benchmark's variance, `None` below two aligned return pairs or
  without benchmark variation;
- the alpha: the strategy's mean return minus beta times the
  benchmark's, `None` without a beta;
- the information ratio: the mean of the two return populations'
  differences over their population standard deviation, `None`
  without variation.

[`Benchmark`] is `None` when the run names no benchmark. This is
distinct from the report's buy-and-hold `benchmarking` section, which
compares the strategy against its own symbol held from the first bar.

## Changes from OpenTern

- **Bugs fixed:**
  - Sharpe and Sortino ignored `risk_free_rate` (fixed 2%).
  - A trailing stop given both `trail_price` and `trail_points` used
    `trail_price`; TradingView uses the nearer.
  - Buy and hold was based on the first bar's open; TradingView bases it
    on the first position's entry.
  - Account size required capped the max margin used at the capital;
    TradingView's formula has no cap.
  - Trade "profit %" had two definitions: the report used the price change
    without commission, and Pine used net profit over the entry value. Now
    the entry value is the one definition.
  - `strategy.convert_to_account`/`convert_to_symbol` were identity
    functions; they now convert.
  - Undefined ratios were NaN, which does not survive JSON.
  - Calling the fill-group API out of order panicked; it now returns.
- **Added:**
  - Currency conversion.
  - The bar magnifier (OpenTern logged it and ignored it).
  - `Props::validate`.
  - Typed `Command`s with Pine's order rules, which OpenTern kept in its
    Pine natives.
  - The replayable `Tape`.
  - Per-side percentages and open P&L, largest trade percentages, the
    equity, drawdown and buy-and-hold series, the List of trades with open
    trades, and the Properties tab.
  - The Monte Carlo permutation analytics of the closed trades
    ([`analytics`]), beyond TradingView.
  - The rolling-window analytics of the closed trades and the equity
    curve ([`rolling`]), beyond TradingView.
  - The seasonality analytics of the realized profit and loss ([`seasonality`]),
    beyond TradingView.
  - The trade-outcome analytics of the run's tail risk, drawdown pain
    and time in market ([`outcomes`]), beyond TradingView.
  - The benchmark comparison of the run's equity against a benchmark
    symbol ([`benchmark`]), beyond TradingView.
- **Moved:** `allow_entry_in` moved from `Props` to the risk rules, where
  `strategy.risk.allow_entry_in` sets it.
- **Not ported:** OpenTern's `quant/` (Strategy Lab), `paper.rs` and
  `alerts.rs`. Joseph has its own paper trading and alerts, and the Lab is a
  later wave.

## Tests and provenance

| File | What it holds |
| --- | --- |
| `tests/opentern_engine.rs` | OpenTern's 14 broker tests with their expected values, including the Pine manual's TSLA margin-call example and the BTCUSDT-derived percent-of-equity sizing. The props and report tests are ported beside the code. |
| `tests/order_fills.rs` | OpenTern's 20 broker-level `calc_on_order_fills` tests (from `crates/pine/tests/order_fills.rs`). Each Pine script is a Rust closure, and the expected fills and execution counts are unchanged. The Pine engine runs all of them as Pine, with the two rollback tests, in `crates/pine/tests/order_fills.rs`. |
| `tests/oracles.rs`, `tests/oracles/order_fills/` | The TradingView order-fill oracles (closing tick, shared tick, path, conditional state): the Pine scripts as data with their provenance and hashes, and the results TradingView showed. The broker ones are Rust closures here; `crates/pine/tests/oracles.rs` runs every script as Pine. |
| `tests/live_bars.rs` | Live-bar order carry-over, including OpenTern's TradingView Replay snapshots (BYBIT:SOLUSDT 4h). |
| `tests/forming_bars.rs` | The host's intrabar feed for `calc_on_every_tick`: the Python twin's once-per-bar historical run, the script running on every forming update only with the property, orders filling once and only on what is new (the same TradingView Replay snapshots), a confirmed bar filling like history, and the tape holding only the closed bars. |
| `tests/emulator.rs` | Joseph's tests: each order type, gaps, the fill-limits assumption, slippage, close fills, OCA, pyramiding, netting, partial closes, sizing, commission, a margin call, every risk rule, currency, the bar magnifier and trailing activation. |
| `src/session.rs`, `src/outcome.rs`, `src/script.rs` (unit tests) | A driven session against `run`; the summary fields; property resolution, session starts, the original calls, command bounds, and `verify` refusing a forged fill, a missing fill, a tape out of range, a fill-stage step and an over-long id. |
| `src/alerts.rs` (unit tests) | The order-fill alert rendering: TradingView's default template, per-order messages, a reversal's legs merged into one alert, disabled orders silent, exit-leg messages, close ids, and the `{{strategy.*}}` and `{{ticker}}` placeholders. |
| `src/analytics.rs` (unit tests) | The permutation analytics against hand-worked values: the fan-chart bands, the final-equity and max-drawdown distributions and the risk of ruin of known trade sets, and the splitmix64 reproducibility. |
| `src/rolling.rs` (unit tests) | The rolling windows against hand-worked values: the trade windows' net profit, win rate, Sharpe and Sortino, the bar windows' equity change and up-bar share, and a short run having no analytics. |
| `src/seasonality.rs` (unit tests) | The seasonality against hand-worked values: the realized profit and loss buckets on the exit time, the entry grid on the entry time, and a run without trades having no seasonality. |
| `src/outcomes.rs` (unit tests) | The trade outcomes against hand-worked values: the interpolated VaR and CVaR, the pain and ulcer indexes, the time in market, and runs without equity or trades carrying no analytics. |
| `src/benchmark.rs` (unit tests) | The benchmark comparison against hand-worked values: a tracking strategy's beta, zero alpha and missing ratio, a diverging strategy's hand-worked beta, alpha and information ratio, and misaligned, empty or dead benchmarks carrying no analytics. |
| `tests/report.rs` | Every report tab against hand-worked values, and the CSV. |

OpenTern's README claims a TradingView match on BINANCE:BTCUSDT 1D over 40
trades. That report and its bars are not in OpenTern's repository, only the
sizing rule derived from it (`percent_of_equity_leaves_room_for_the_commission`),
so there is no fixture to port.

## Wiring the consumers

Every consumer is wired (C-WP16):

1. **Pine engine (`crates/pine`).** `strategy.*` maps onto
   `Broker::apply` and the readers, `PineStudy::bar` runs the low-level
   loop with state rollback and `resume_fill_bar`, the bar magnifier reads
   the host's lower-timeframe feed, the rate comes from
   `Host::currency_rate`, fills raise order-fill alerts, and a run returns
   the [`StrategyReport`]. `joseph-pine-host` adds the [`Summary`] fields.
   The oracle scripts in `tests/oracles/order_fills/` run there as Pine.
   See `crates/pine/README.md`, "Strategies".
2. **Rust script SDK (`crates/script-sdk`).** `StrategyContext` drives a
   [`ScriptSession`]; `ctx.strategy()` exposes every [`Command`], and the
   original `entry`/`close`/`cancel` calls map through
   [`target_commands`]. The guest's result carries the [`Backtest`]
   record, and the fills raise order-fill alerts from the shared [`alerts`]
   module. The guest workspace still builds on 1.88 for Wasm.
3. **Python script SDK (`joseph_script`, `joseph.scripts.worker`).** The
   same through `crates/backtest-py`, whose worker records the order-fill
   alerts the [`alerts`] module renders; the tenant runner image ships the
   wheel.
4. **Market services.** Both verify the record with [`verify_run`] (the
   Python service through `joseph_backtest.verify`) and return the
   [`StrategyReport`] as the result's `strategy` with the [`Summary`]
   fields. Run settings come from [`RunSettings::from_request`]: the
   instrument's tick size and minimum quantity, `strategy_properties`, and
   the older `initial_equity`, `commission_bps` (percent commission of
   `bps / 100`) and `slippage_bps` (whole ticks at the first bar's open).
5. **Contracts and Terminal.** `StrategyReportOutput` in
   `joseph-terminal/packages/contracts/schemas/strategy-report.schema.json`
   describes the report, its fills and waiting orders as this crate
   serializes them. `ScriptResult.strategy` carries it for every strategy
   (Pine results also keep it in `pine.strategy`);
   `crates/pine-host/tests/report_contract.rs` validates a Pine run and
   Python and Rust SDK runs against it. The Terminal's Strategy Report
   panel, equity chart, Strategy Properties dialog and execution marks read
   it (C-WP18 to C-WP20; `strategyReportOf` in
   `joseph-terminal/apps/web/src/features/strategy`).

[`script_props`] accepts `calc_on_order_fills`, `calc_on_every_tick`
(C-WP17), `use_bar_magnifier` and `currency` for SDK runs, both SDK
surfaces declare the names, and all four take effect:
`calc_on_order_fills` fill-group executions run through the
[`ScriptSession`] and replay in the host's verification;
`use_bar_magnifier` walks the lower-timeframe bars the hosts fetch per
chart bar (`magnifier_tf` picks the timeframe, as TradingView does);
`currency` converts at the pair's previous daily closes
(`RunSettings::currency_rates`, resolved by `fx_rate_at`); and
`calc_on_every_tick`'s per-tick driver is the forming-bar feed —
`Session::begin_forming` and `Session::update_forming` walk each
snapshot of a live bar, resuming the broker's walk so orders fill once
and only on what is new, and running the script on every update with
the property. A historical run executes once per closed bar either way,
as the Python twin runs it.

[`Broker`]: src/broker.rs
[`Command`]: src/strategy.rs
[`Tape`]: src/run.rs
[`replay`]: src/run.rs
[`Session`]: src/session.rs
[`ScriptSession`]: src/script.rs
[`Backtest`]: src/script.rs
[`verify_run`]: src/script.rs
[`verify_json`]: src/script.rs
[`script_props`]: src/script.rs
[`check_command`]: src/script.rs
[`new_sessions`]: src/script.rs
[`Report`]: src/report.rs
[`target_commands`]: src/script.rs
[`RunSettings::from_request`]: src/script.rs
[`StrategyReport`]: src/outcome.rs
[`Summary`]: src/outcome.rs
[`summarize`]: src/outcome.rs
[`Props`]: src/props.rs
[`BarInput`]: src/bar.rs
[`Ctx::stage`]: src/run.rs
[`Ctx::send`]: src/run.rs
[`RiskRule`]: src/risk.rs
[`RiskHalt`]: src/risk.rs
[`EntryArgs`]: src/strategy.rs
[`ExitArgs`]: src/strategy.rs
[`CloseArgs`]: src/strategy.rs
[`CloseAllArgs`]: src/strategy.rs
[`alerts`]: src/alerts.rs
[`analytics`]: src/analytics.rs
[`MonteCarlo`]: src/analytics.rs
[`rolling`]: src/rolling.rs
[`Rolling`]: src/rolling.rs
[`seasonality`]: src/seasonality.rs
[`Seasonality`]: src/seasonality.rs
[`SeasonMonth`]: src/seasonality.rs
[`SeasonYear`]: src/seasonality.rs
[`SeasonWeekday`]: src/seasonality.rs
[`SeasonEntryCell`]: src/seasonality.rs
[`outcomes`]: src/outcomes.rs
[`Outcomes`]: src/outcomes.rs
[`RiskTail`]: src/outcomes.rs
[`benchmark`]: src/benchmark.rs
[`Benchmark`]: src/benchmark.rs
[`Lot`]: src/ledger.rs
[`Trade`]: src/ledger.rs
[`Report::new(&broker, &bars)`]: src/report.rs
[`Report::with_context`]: src/report.rs
[`trades_csv`]: src/csv.rs
