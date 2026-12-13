/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview DEMO broker and Strategy Report: a small TypeScript
 * stand-in for the engine's `joseph-backtest` crate so DEMO strategy runs
 * return the same `StrategyReportOutput` contract the Market services
 * return. It covers market orders only (entries that reverse, closes,
 * pyramiding, the three sizing modes, the three commission modes, slippage
 * in ticks, fills on the next open or on the close, margin checks and the
 * metric formulas of `crates/backtest/README.md`). It is DEMO display data:
 * the engine's emulator is the reference, and DEMO results are labelled as
 * such.
 */

import type {
  BacktestDistribution,
  BacktestEquityPoint,
  BacktestFill,
  BacktestMonteCarlo,
  BacktestOrder,
  BacktestOutcomes,
  BacktestPeriod,
  BacktestProps,
  BacktestReport,
  BacktestRiskTail,
  BacktestRolling,
  BacktestRollingPoint,
  BacktestRollingSeries,
  BacktestSeasonality,
  BacktestSideStats,
  BacktestSignalStats,
  BacktestStreaks,
  BacktestTimeBucket,
  BacktestTimePatterns,
  BacktestTradeRow,
  StrategyReportOutput,
} from '@joseph/contracts';

/** One bar a DEMO strategy runs on. */
export interface DemoStrategyBar {
  /** Bar start, UTC epoch ms. */
  time_ms: number;
  /** Open. */
  open: number;
  /** High. */
  high: number;
  /** Low. */
  low: number;
  /** Close. */
  close: number;
}

/** A market order a DEMO strategy places on a bar's close. */
export interface DemoOrder {
  /** `long`/`short` enter (reversing an opposite position); `close` exits. */
  action: 'long' | 'short' | 'close';
  /** Order id (the entry's id, or the exit's). */
  id: string;
  /** Comment shown as the signal; empty uses the id. */
  comment?: string;
}

/** What the host knows about a run besides the bars. */
export interface DemoReportContext {
  /** Symbol shown on the Properties tab. */
  symbol: string;
  /** Timeframe shown on the Properties tab. */
  timeframe: string;
  /** Script inputs as displayed. */
  inputs: ReadonlyArray<{name: string; value: string}>;
}

/** An open entry. */
interface Lot {
  /** Entry id. */
  id: string;
  /** Entry signal. */
  signal: string;
  /** Whether long. */
  long: boolean;
  /** Contracts. */
  qty: number;
  /** Entry price. */
  price: number;
  /** Entry bar index. */
  bar: number;
  /** Entry bar start. */
  time: number;
  /** Entry commission still carried. */
  commission: number;
  /** Highest price while open. */
  hi: number;
  /** Lowest price while open. */
  lo: number;
}

/** A closed trade. */
interface Trade {
  /** Whether long. */
  long: boolean;
  /** Contracts. */
  qty: number;
  /** Entry id and signal. */
  entryId: string;
  /** Entry signal. */
  entrySignal: string;
  /** Entry bar index. */
  entryBar: number;
  /** Entry bar start. */
  entryTime: number;
  /** Entry price. */
  entryPrice: number;
  /** Exit id. */
  exitId: string;
  /** Exit signal. */
  exitSignal: string;
  /** Exit bar index. */
  exitBar: number;
  /** Exit bar start. */
  exitTime: number;
  /** Exit price. */
  exitPrice: number;
  /** Profit after both commissions. */
  pnl: number;
  /** Both commissions. */
  commission: number;
  /** Entry commission. */
  entryCommission: number;
  /** Largest open profit. */
  runup: number;
  /** Largest open loss (zero or less). */
  drawdown: number;
}

/**
 * Reads a number from loosely typed `strategy()` arguments.
 * @param args Arguments.
 * @param key Argument name.
 * @param fallback Value when missing or not finite.
 * @return Number.
 */
function argNumber(
  args: Readonly<Record<string, unknown>>,
  key: string,
  fallback: number
): number {
  const value = args[key];
  return typeof value === 'number' && Number.isFinite(value) ? value : fallback;
}

/**
 * Reads a string, dropping a Pine namespace such as `strategy.`.
 * @param args Arguments.
 * @param key Argument name.
 * @return Text, or an empty string.
 */
function argText(args: Readonly<Record<string, unknown>>, key: string): string {
  const value = args[key];
  return typeof value === 'string' ? value : '';
}

/**
 * Returns the properties of `strategy()` arguments, as the engine's
 * `Props::from_json` reads them (Pine v6 defaults).
 * @param args `strategy()` arguments, overrides already applied.
 * @param mintick Symbol tick size.
 * @return Properties the run uses.
 */
export function demoProps(
  args: Readonly<Record<string, unknown>>,
  mintick: number
): BacktestProps {
  const count = (key: string) => {
    const value = argNumber(args, key, 0);
    return value > 0 ? Math.floor(value) : 0;
  };
  const qtyType = argText(args, 'default_qty_type').replace('strategy.', '');
  const commission = argText(args, 'commission_type').replace(
    'strategy.commission.',
    ''
  );
  const currency = argText(args, 'currency').replace('currency.', '');
  const v6 = argNumber(args, 'pine_version', 6) >= 6;
  const margin = v6 ? 100 : 0;
  return {
    initial_capital: argNumber(args, 'initial_capital', 1_000_000),
    qty_type:
      qtyType === 'cash' || qtyType === 'percent_of_equity' ? qtyType : 'fixed',
    qty_value: argNumber(args, 'default_qty_value', 1),
    pyramiding: count('pyramiding'),
    commission_type:
      commission === 'cash_per_contract' || commission === 'cash_per_order'
        ? commission
        : 'percent',
    commission_value: argNumber(args, 'commission_value', 0),
    slippage: count('slippage'),
    process_orders_on_close: args.process_orders_on_close === true,
    calc_on_order_fills: args.calc_on_order_fills === true,
    calc_on_every_tick: args.calc_on_every_tick === true,
    mintick: mintick > 0 ? mintick : 0.01,
    margin_long: argNumber(args, 'margin_long', margin),
    margin_short: argNumber(args, 'margin_short', margin),
    min_qty: 0,
    nearest_exit: v6,
    close_entries_rule:
      argText(args, 'close_entries_rule').toLowerCase() === 'any'
        ? 'any'
        : 'fifo',
    fill_limits_assumption: count('backtest_fill_limits_assumption'),
    risk_free_rate: argNumber(args, 'risk_free_rate', 2),
    use_bar_magnifier: args.use_bar_magnifier === true,
    ...(currency && currency !== 'NONE' ? {currency} : {}),
  };
}

/**
 * Returns `part` in percent of `whole`, 0 when `whole` is 0.
 * @param part Part.
 * @param whole Whole.
 * @return Percent.
 */
function percentOf(part: number, whole: number): number {
  return whole === 0 ? 0 : (part / whole) * 100;
}

/**
 * Returns `a / b`, null when `b` is 0.
 * @param a Dividend.
 * @param b Divisor.
 * @return Ratio or null.
 */
function ratio(a: number, b: number): number | null {
  return b === 0 ? null : a / b;
}

/**
 * Returns the mean, null when empty.
 * @param values Values.
 * @return Mean or null.
 */
function mean(values: readonly number[]): number | null {
  return values.length
    ? values.reduce((sum, value) => sum + value, 0) / values.length
    : null;
}

/**
 * Returns the commission of one fill.
 * @param props Properties.
 * @param qty Contracts.
 * @param price Fill price.
 * @return Commission in account currency.
 */
function commissionOf(props: BacktestProps, qty: number, price: number) {
  switch (props.commission_type) {
    case 'cash_per_contract':
      return qty * props.commission_value;
    case 'cash_per_order':
      return props.commission_value;
    default:
      return (qty * price * props.commission_value) / 100;
  }
}

/**
 * Returns the profit of a lot at `price`, before its entry commission.
 * @param lot Open entry.
 * @param price Mark price.
 * @return Profit.
 */
function lotProfit(lot: Lot, price: number): number {
  return (lot.long ? price - lot.price : lot.price - price) * lot.qty;
}

/** Broker state of one DEMO run. */
class DemoBroker {
  readonly lots: Lot[] = [];
  readonly trades: Trade[] = [];
  readonly fills: BacktestFill[] = [];
  readonly equity: number[] = [];
  readonly equityHi: number[] = [];
  readonly equityLo: number[] = [];
  readonly position: number[] = [];
  net = 0;

  /**
   * Creates a broker.
   * @param props Properties.
   */
  constructor(readonly props: BacktestProps) {}

  /**
   * Returns the signed position.
   * @return Contracts, positive long.
   */
  size(): number {
    return this.lots.reduce(
      (sum, lot) => sum + (lot.long ? lot.qty : -lot.qty),
      0
    );
  }

  /**
   * Returns equity marked at `price`, entry commission left out of open
   * profit as the engine does.
   * @param price Mark price.
   * @return Equity.
   */
  equityAt(price: number): number {
    return (
      this.props.initial_capital +
      this.net +
      this.lots.reduce((sum, lot) => sum + lotProfit(lot, price), 0)
    );
  }

  /**
   * Sizes an order without a quantity at the close it is placed on.
   * @param close Placement close.
   * @return Contracts.
   */
  defaultQty(close: number): number {
    const {qty_type: type, qty_value: value} = this.props;
    if (type === 'fixed') return value;
    if (close <= 0) return 0;
    if (type === 'cash') return value / close;
    const room =
      this.props.commission_type === 'percent'
        ? 1 + this.props.commission_value / 100
        : 1;
    return (this.equityAt(close) * value) / 100 / close / room;
  }

  /**
   * Closes every open lot at `price`.
   * @param bar Bar index.
   * @param time Bar start.
   * @param price Fill price.
   * @param id Exit id.
   * @param signal Exit signal.
   * @return Index of the closing fill, or null when flat.
   */
  closeAll(
    bar: number,
    time: number,
    price: number,
    id: string,
    signal: string
  ): number | null {
    if (!this.lots.length) return null;
    const qty = this.size();
    const exitCommission = commissionOf(this.props, Math.abs(qty), price);
    const total = Math.abs(qty);
    for (const lot of this.lots.splice(0)) {
      const share = total ? (exitCommission * lot.qty) / total : 0;
      const gross = lotProfit(lot, price);
      const pnl = gross - lot.commission - share;
      this.net += pnl;
      this.trades.push({
        long: lot.long,
        qty: lot.qty,
        entryId: lot.id,
        entrySignal: lot.signal,
        entryBar: lot.bar,
        entryTime: lot.time,
        entryPrice: lot.price,
        exitId: id,
        exitSignal: signal,
        exitBar: bar,
        exitTime: time,
        exitPrice: price,
        pnl,
        commission: lot.commission + share,
        entryCommission: lot.commission,
        runup: Math.max(0, lotProfit(lot, lot.long ? lot.hi : lot.lo)),
        drawdown: Math.min(0, lotProfit(lot, lot.long ? lot.lo : lot.hi)),
      });
    }
    this.fills.push({
      bar,
      time_ms: time,
      price,
      qty: -qty,
      id,
      comment: signal,
      exit: true,
      kind: 'close',
    });
    return this.fills.length - 1;
  }

  /**
   * Fills one order.
   * @param order Order.
   * @param qty Contracts sized at placement.
   * @param bar Bar index.
   * @param time Bar start.
   * @param price Unslipped fill price.
   */
  fill(
    order: DemoOrder,
    qty: number,
    bar: number,
    time: number,
    price: number
  ): void {
    const signal = order.comment || order.id;
    const slip = this.props.slippage * this.props.mintick;
    if (order.action === 'close') {
      const long = this.size() > 0;
      this.closeAll(
        bar,
        time,
        long ? price - slip : price + slip,
        order.id,
        signal
      );
      return;
    }
    const long = order.action === 'long';
    const at = long ? price + slip : price - slip;
    const size = this.size();
    let reversal: number | null = null;
    if ((long && size < 0) || (!long && size > 0)) {
      reversal = this.closeAll(bar, time, at, order.id, signal);
    } else if (this.lots.length >= Math.max(1, this.props.pyramiding)) {
      return;
    }
    if (!(qty > 0)) return;
    const margin = long ? this.props.margin_long : this.props.margin_short;
    if ((qty * at * margin) / 100 > this.equityAt(at)) return;
    const commission = commissionOf(this.props, qty, at);
    this.lots.push({
      id: order.id,
      signal,
      long,
      qty,
      price: at,
      bar,
      time,
      commission,
      hi: at,
      lo: at,
    });
    this.fills.push({
      bar,
      time_ms: time,
      price: at,
      qty: long ? qty : -qty,
      id: order.id,
      comment: signal,
      exit: false,
      kind: 'entry',
      ...(reversal === null ? {} : {reversal_close: reversal}),
    });
  }

  /**
   * Marks the bar: lot extremes, equity at the close and its range.
   * @param bar Bar.
   */
  mark(bar: DemoStrategyBar): void {
    for (const lot of this.lots) {
      lot.hi = Math.max(lot.hi, bar.high);
      lot.lo = Math.min(lot.lo, bar.low);
    }
    const close = this.equityAt(bar.close);
    const a = this.equityAt(bar.high);
    const b = this.equityAt(bar.low);
    this.equity.push(close);
    this.equityHi.push(Math.max(close, a, b));
    this.equityLo.push(Math.min(close, a, b));
    this.position.push(this.size());
  }
}

/**
 * Computes one side's metrics.
 * @param trades Closed trades of the side.
 * @param capital Initial capital.
 * @param positions Signed positions at each close kept for the side.
 * @param open Open profit and count of the side.
 * @return Side metrics.
 */
function sideStats(
  trades: readonly Trade[],
  capital: number,
  positions: readonly number[],
  open: {pnl: number; count: number}
): BacktestSideStats {
  const pct = (t: Trade) => percentOf(t.pnl, t.qty * t.entryPrice);
  const wins = trades.filter(t => t.pnl > 0);
  const losses = trades.filter(t => t.pnl < 0);
  const net = trades.reduce((sum, t) => sum + t.pnl, 0);
  const grossProfit = wins.reduce((sum, t) => sum + t.pnl, 0);
  const grossLoss = -losses.reduce((sum, t) => sum + t.pnl, 0);
  const avgWin = mean(wins.map(t => t.pnl));
  const avgLoss = mean(losses.map(t => t.pnl));
  const bars = (set: readonly Trade[]) =>
    mean(set.map(t => t.exitBar - t.entryBar));
  const largestWin = wins.length ? Math.max(...wins.map(t => t.pnl)) : null;
  const largestLoss = losses.length
    ? Math.min(...losses.map(t => t.pnl))
    : null;
  return {
    net_profit: net,
    net_profit_pct: percentOf(net, capital),
    gross_profit: grossProfit,
    gross_profit_pct: percentOf(grossProfit, capital),
    gross_loss: grossLoss,
    gross_loss_pct: percentOf(grossLoss, capital),
    profit_factor: ratio(grossProfit, grossLoss),
    commission: trades.reduce((sum, t) => sum + t.commission, 0),
    total_trades: trades.length,
    winners: wins.length,
    losers: losses.length,
    even: trades.length - wins.length - losses.length,
    percent_profitable: ratio(wins.length * 100, trades.length),
    avg_trade: mean(trades.map(t => t.pnl)),
    avg_trade_pct: mean(trades.map(pct)),
    avg_win: avgWin,
    avg_win_pct: mean(wins.map(pct)),
    avg_loss: avgLoss,
    avg_loss_pct: mean(losses.map(pct)),
    win_loss_ratio:
      avgWin !== null && avgLoss !== null
        ? ratio(avgWin, Math.abs(avgLoss))
        : null,
    largest_win: largestWin,
    largest_win_pct: wins.length ? Math.max(...wins.map(pct)) : null,
    largest_win_pct_of_gross:
      largestWin === null ? null : ratio(largestWin * 100, grossProfit),
    largest_loss: largestLoss,
    largest_loss_pct: losses.length ? Math.min(...losses.map(pct)) : null,
    largest_loss_pct_of_gross:
      largestLoss === null
        ? null
        : ratio(Math.abs(largestLoss) * 100, grossLoss),
    avg_bars: bars(trades),
    avg_bars_win: bars(wins),
    avg_bars_loss: bars(losses),
    max_contracts: positions.reduce((max, p) => Math.max(max, Math.abs(p)), 0),
    open_pnl: open.pnl,
    open_trades: open.count,
  };
}

/**
 * Computes the streaks of consecutive winning and losing trades, as the
 * engine's `streaks`. An even trade breaks both runs.
 * @param trades Closed trades in closing order.
 * @return The longest win and loss runs and the current run.
 */
function streaks(trades: readonly Trade[]): BacktestStreaks {
  let longestWin = {count: 0, amount: 0};
  let longestLoss = {count: 0, amount: 0};
  let win = {count: 0, amount: 0};
  let loss = {count: 0, amount: 0};
  for (const t of trades) {
    if (t.pnl > 0) {
      loss = {count: 0, amount: 0};
      win = {count: win.count + 1, amount: win.amount + t.pnl};
      if (win.count > longestWin.count) longestWin = win;
    } else if (t.pnl < 0) {
      win = {count: 0, amount: 0};
      loss = {count: loss.count + 1, amount: loss.amount - t.pnl};
      if (loss.count > longestLoss.count) longestLoss = loss;
    } else {
      win = {count: 0, amount: 0};
      loss = {count: 0, amount: 0};
    }
  }
  return {
    longest_win_count: longestWin.count,
    longest_win_amount: longestWin.amount,
    longest_loss_count: longestLoss.count,
    longest_loss_amount: longestLoss.amount,
    current: win.count >= loss.count ? win.count : -loss.count,
  };
}

/**
 * Buckets trades by the hour, day of week and month (UTC) they were opened
 * in, as the engine's `time_patterns`.
 * @param trades Closed trades.
 * @return The hour, weekday and month buckets, each sorted by key.
 */
function timePatterns(trades: readonly Trade[]): BacktestTimePatterns {
  const bucket = (key: (t: Trade) => number): BacktestTimeBucket[] => {
    const groups = new Map<number, Trade[]>();
    for (const t of trades) {
      const k = key(t);
      const group = groups.get(k);
      if (group) {
        group.push(t);
      } else {
        groups.set(k, [t]);
      }
    }
    return [...groups.entries()]
      .sort((a, b) => a[0] - b[0])
      .map(([k, ts]) => {
        const winners = ts.filter(t => t.pnl > 0).length;
        return {
          key: k,
          trades: ts.length,
          winners,
          win_rate: ratio(winners * 100, ts.length),
          net_profit: ts.reduce((sum, t) => sum + t.pnl, 0),
          avg_bars: mean(ts.map(t => t.exitBar - t.entryBar)),
        };
      });
  };
  return {
    hour: bucket(t => new Date(t.entryTime).getUTCHours()),
    weekday: bucket(t => new Date(t.entryTime).getUTCDay()),
    month: bucket(t => new Date(t.entryTime).getUTCMonth() + 1),
  };
}

/**
 * Groups trades by entry signal (comment, else id), as the engine's
 * `signals`.
 * @param trades Closed trades.
 * @return One row per signal, sorted by signal name.
 */
function signals(trades: readonly Trade[]): BacktestSignalStats[] {
  const groups = new Map<string, Trade[]>();
  for (const t of trades) {
    const signal = t.entrySignal || t.entryId;
    const group = groups.get(signal);
    if (group) {
      group.push(t);
    } else {
      groups.set(signal, [t]);
    }
  }
  return [...groups.entries()]
    .sort((a, b) => {
      if (a[0] < b[0]) return -1;
      if (a[0] > b[0]) return 1;
      return 0;
    })
    .map(([signal, ts]) => {
      const winners = ts.filter(t => t.pnl > 0).length;
      return {
        signal,
        trades: ts.length,
        winners,
        win_rate: ratio(winners * 100, ts.length),
        net_profit: ts.reduce((sum, t) => sum + t.pnl, 0),
        gross_profit: ts
          .filter(t => t.pnl > 0)
          .reduce((sum, t) => sum + t.pnl, 0),
        gross_loss: -ts
          .filter(t => t.pnl < 0)
          .reduce((sum, t) => sum + t.pnl, 0),
      };
    });
}

/** The PRNG seed the engine's reports permute with by default. */
const DEFAULT_SEED = 20261214;

/** The permutation draws the engine's reports run by default. */
const DEFAULT_DRAWS = 1000;

/**
 * Returns the engine's splitmix64 PRNG: 64-bit wrapping arithmetic via
 * BigInt, seeded with `seed`, so DEMO reports permute exactly like the
 * engine's.
 * @param seed PRNG seed.
 * @return Generator of the next 64-bit values.
 */
function splitmix64(seed: number): () => bigint {
  const mask = (1n << 64n) - 1n;
  let state = BigInt(seed);
  return () => {
    state = (state + 0x9e3779b97f4a7c15n) & mask;
    let z = state;
    z = ((z ^ (z >> 30n)) * 0xbf58476d1ce4e5b9n) & mask;
    z = ((z ^ (z >> 27n)) * 0x94d049bb133111ebn) & mask;
    return z ^ (z >> 31n);
  };
}

/**
 * Returns the `q` percentile (0-1) of the SORTED `values`, linearly
 * interpolated between the two order statistics, as the engine's.
 * @param sorted Values in ascending order.
 * @param q Percentile.
 * @return Percentile.
 */
function percentile(sorted: readonly number[], q: number): number {
  if (sorted.length === 0) return 0;
  const position = q * (sorted.length - 1);
  const low = Math.floor(position);
  const high = Math.ceil(position);
  const fraction = position - low;
  return (sorted[low] ?? 0) * (1 - fraction) + (sorted[high] ?? 0) * fraction;
}

/**
 * Returns the percentiles of `values` across the draws, as the engine's.
 * @param values One value per draw.
 * @return Min, P5, median, P95 and max.
 */
function distribution(values: readonly number[]): BacktestDistribution {
  const sorted = [...values].sort((a, b) => a - b);
  return {
    min: sorted[0] ?? 0,
    p5: percentile(sorted, 0.05),
    p50: percentile(sorted, 0.5),
    p95: percentile(sorted, 0.95),
    max: sorted[sorted.length - 1] ?? 0,
  };
}

/**
 * Computes the Monte Carlo analytics of the closed trades' order
 * permutation, as the engine's `monte_carlo`: the trades' profits are
 * fixed but their order is unknown, so the order is permuted
 * `DEFAULT_DRAWS` times from the fixed seed and the equity fan-chart
 * bands, the final-equity and max-drawdown distributions and the risk of
 * ruin are reported. Null when there are no trades to permute.
 * @param trades Closed trades.
 * @param capital Initial capital.
 * @return Analytics, or null without trades.
 */
function monteCarlo(
  trades: readonly Trade[],
  capital: number
): BacktestMonteCarlo | null {
  const n = trades.length;
  if (n === 0) return null;
  const profits = trades.map(t => t.pnl);
  const next = splitmix64(DEFAULT_SEED);
  // rows[i] collects, per draw, the equity after i trades.
  const rows: number[][] = Array.from({length: n + 1}, () => []);
  const finals: number[] = [];
  const drawdowns: number[] = [];
  let ruined = 0;
  const order: number[] = Array.from({length: n}, (_, i) => i);
  for (let draw = 0; draw < DEFAULT_DRAWS; draw += 1) {
    // Fisher-Yates: a uniform permutation of the trade order.
    for (let i = n - 1; i >= 1; i -= 1) {
      const j = Number(next() % BigInt(i + 1));
      const tmp = order[i] ?? 0;
      order[i] = order[j] ?? 0;
      order[j] = tmp;
    }
    let equity = capital;
    let peak = capital;
    let drawdown = 0;
    let depleted = false;
    rows[0]?.push(capital);
    for (let step = 0; step < n; step += 1) {
      equity += profits[order[step] ?? 0] ?? 0;
      rows[step + 1]?.push(equity);
      peak = Math.max(peak, equity);
      drawdown = Math.max(drawdown, peak - equity);
      if (equity <= 0) depleted = true;
    }
    if (depleted) ruined += 1;
    finals.push(equity);
    drawdowns.push(drawdown);
  }
  const p5: number[] = [];
  const p50: number[] = [];
  const p95: number[] = [];
  for (const row of rows) {
    row.sort((a, b) => a - b);
    p5.push(percentile(row, 0.05));
    p50.push(percentile(row, 0.5));
    p95.push(percentile(row, 0.95));
  }
  return {
    draws: DEFAULT_DRAWS,
    seed: DEFAULT_SEED,
    final_equity: distribution(finals),
    max_drawdown: distribution(drawdowns),
    risk_of_ruin: ruined / DEFAULT_DRAWS,
    bands: {p5, p50, p95},
  };
}

/** The trade-window size the engine's reports roll by default. */
const DEFAULT_ROLLING_TRADES = 30;

/** The bar-window size the engine's reports roll by default. */
const DEFAULT_ROLLING_BARS = 100;

/** The confidence level the engine's reports take VaR and CVaR at. */
const DEFAULT_CONFIDENCE = 95;

/**
 * Returns the rolling series of `window` consecutive closed trades, as
 * the engine's `rolling`: the windows slide one trade at a time, and
 * each reports its net profit, win rate, Sharpe and Sortino over the
 * trades' profits relative to their entry values.
 * @param trades Closed trades.
 * @param window Window size in trades.
 * @return Series, or null when the run has fewer trades than the window.
 */
function tradeSeries(
  trades: readonly Trade[],
  window: number
): BacktestRollingSeries | null {
  const n = trades.length;
  if (window === 0 || n < window) return null;
  const points: BacktestRollingPoint[] = [];
  for (let start = 0; start <= n - window; start += 1) {
    const slice = trades.slice(start, start + window);
    const last = slice.at(-1);
    if (!last) continue;
    const net = slice.reduce((sum, t) => sum + t.pnl, 0);
    const wins = slice.filter(t => t.pnl > 0).length;
    const returns = slice.map(t => {
      const value = t.qty * t.entryPrice;
      return value > 0 ? t.pnl / value : 0;
    });
    const {sharpe, sortino} = sharpeSortino(returns, 0);
    points.push({
      index: start + window,
      time_ms: last.exitTime,
      net_profit: net,
      win_rate: (wins * 100) / window,
      sharpe,
      sortino,
    });
  }
  return {window, points};
}

/**
 * Returns the rolling series of `window` consecutive bars over the
 * equity curve, as the engine's `rolling`: the windows slide one bar at
 * a time, and each reports the equity's change across the window, its
 * share of up bars and their Sharpe and Sortino over the close-to-close
 * returns.
 * @param equity Close equity per bar.
 * @param times Bar starts.
 * @param capital Initial capital, the first bar's base.
 * @param window Window size in bars.
 * @return Series, or null when the run has fewer bars than the window.
 */
function barSeries(
  equity: readonly number[],
  times: readonly number[],
  capital: number,
  window: number
): BacktestRollingSeries | null {
  const n = equity.length;
  if (window === 0 || n < window || times.length < n) return null;
  const returns = equity.map((value, i) => {
    const base = i > 0 ? (equity[i - 1] ?? 0) : capital;
    return base > 0 ? value / base - 1 : 0;
  });
  const points: BacktestRollingPoint[] = [];
  for (let start = 0; start <= n - window; start += 1) {
    const end = start + window - 1;
    const base = start > 0 ? (equity[start - 1] ?? 0) : capital;
    const windowReturns = returns.slice(start, end + 1);
    const wins = windowReturns.filter(r => r > 0).length;
    const {sharpe, sortino} = sharpeSortino(windowReturns, 0);
    points.push({
      index: end,
      time_ms: times[end] ?? 0,
      net_profit: (equity[end] ?? 0) - base,
      win_rate: (wins * 100) / window,
      sharpe,
      sortino,
    });
  }
  return {window, points};
}

/**
 * Computes the report's rolling-window analytics, as the engine's
 * `rolling`: the windows of consecutive closed trades and the windows
 * of consecutive bars over the equity curve. Null when the run has too
 * little data for both windows.
 * @param trades Closed trades.
 * @param equity Close equity per bar.
 * @param times Bar starts.
 * @param capital Initial capital.
 * @return Analytics, or null without data for either window.
 */
function rolling(
  trades: readonly Trade[],
  equity: readonly number[],
  times: readonly number[],
  capital: number
): BacktestRolling | null {
  const tradeWindows = tradeSeries(trades, DEFAULT_ROLLING_TRADES);
  const barWindows = barSeries(equity, times, capital, DEFAULT_ROLLING_BARS);
  if (!tradeWindows && !barWindows) return null;
  return {trades: tradeWindows, bars: barWindows};
}

/**
 * Sums one seasonality bucket of trades.
 * @param ts Trades of the bucket.
 * @return Net profit, trade count and winner count.
 */
function seasonBucket(ts: readonly Trade[]): {
  net_profit: number;
  trades: number;
  winners: number;
} {
  return {
    net_profit: ts.reduce((sum, t) => sum + t.pnl, 0),
    trades: ts.length,
    winners: ts.filter(t => t.pnl > 0).length,
  };
}

/**
 * Computes the report's seasonality, as the engine's `seasonality`:
 * the realized profit and loss by month, year and weekday, bucketed on
 * the trades' exit time (when the profit is realized), and the entry
 * grid of profit and loss by entry hour and weekday. Null without
 * closed trades.
 * @param trades Closed trades.
 * @return Analytics, or null without trades.
 */
function seasonality(trades: readonly Trade[]): BacktestSeasonality | null {
  if (!trades.length) return null;
  const push = (groups: Map<number, Trade[]>, key: number, t: Trade) => {
    const group = groups.get(key);
    if (group) {
      group.push(t);
    } else {
      groups.set(key, [t]);
    }
  };
  const monthGroups = new Map<number, Trade[]>();
  const yearGroups = new Map<number, Trade[]>();
  const weekdayGroups: Trade[][] = Array.from({length: 7}, () => []);
  const entryGroups = new Map<number, Trade[]>();
  for (const t of trades) {
    const exit = new Date(t.exitTime);
    const year = exit.getUTCFullYear();
    // The key sorts months by year then month.
    push(monthGroups, year * 12 + exit.getUTCMonth() + 1, t);
    push(yearGroups, year, t);
    weekdayGroups[exit.getUTCDay()]?.push(t);
    const entry = new Date(t.entryTime);
    push(entryGroups, entry.getUTCDay() * 24 + entry.getUTCHours(), t);
  }
  return {
    months: [...monthGroups.entries()]
      .sort((a, b) => a[0] - b[0])
      .map(([key, ts]) => ({
        year: Math.floor((key - 1) / 12),
        month: ((key - 1) % 12) + 1,
        ...seasonBucket(ts),
      })),
    years: [...yearGroups.entries()]
      .sort((a, b) => a[0] - b[0])
      .map(([year, ts]) => ({year, ...seasonBucket(ts)})),
    weekdays: weekdayGroups.map((ts, weekday) => ({
      weekday,
      ...seasonBucket(ts),
    })),
    entry: [...entryGroups.entries()]
      .sort((a, b) => a[0] - b[0])
      .map(([key, ts]) => ({
        weekday: Math.floor(key / 24),
        hour: key % 24,
        ...seasonBucket(ts),
      })),
  };
}

/**
 * Returns the VaR and CVaR of `returns` at `confidence` percent, as the
 * engine's `risk_tail`: VaR is the (100 − confidence) percentile,
 * linearly interpolated, and CVaR the mean of the returns at or below
 * it (zero when the tail is empty).
 * @param returns One return per sample.
 * @param confidence Confidence level, percent.
 * @return The tail figures.
 */
function riskTail(
  returns: readonly number[],
  confidence: number
): BacktestRiskTail {
  const sorted = [...returns].sort((a, b) => a - b);
  const varValue = percentile(sorted, 1 - confidence / 100);
  const tail = sorted.filter(r => r <= varValue);
  const cvar = tail.length
    ? tail.reduce((sum, r) => sum + r, 0) / tail.length
    : 0;
  return {confidence, var: varValue, cvar};
}

/**
 * Computes the trade-outcome analytics, as the engine's `outcomes`: the
 * VaR and CVaR of the closed trades' returns (profit over entry value)
 * and of the equity curve's close-to-close returns (the first bar
 * measured against the capital), the pain and ulcer indexes of the
 * equity curve's drawdowns from their running peaks, and the share of
 * bars closed with a position. Null without equity.
 * @param trades Closed trades.
 * @param equity Close equity per bar.
 * @param positions Signed positions at each close.
 * @param capital Initial capital.
 * @return Analytics, or null without equity.
 */
function outcomes(
  trades: readonly Trade[],
  equity: readonly number[],
  positions: readonly number[],
  capital: number
): BacktestOutcomes | null {
  if (!equity.length) return null;
  const tradeReturns = trades.length
    ? riskTail(
        trades
          .filter(t => t.qty * t.entryPrice > 0)
          .map(t => t.pnl / (t.qty * t.entryPrice)),
        DEFAULT_CONFIDENCE
      )
    : null;
  const returns: number[] = [];
  let prev = capital;
  for (const value of equity) {
    if (prev > 0) returns.push(value / prev - 1);
    prev = value;
  }
  const equityReturns = riskTail(returns, DEFAULT_CONFIDENCE);
  let peak = capital;
  let painSum = 0;
  let ulcerSqSum = 0;
  for (const value of equity) {
    peak = Math.max(peak, value);
    const drawdown = Math.max(0, peak - value);
    painSum += drawdown;
    const depth = peak > 0 ? (drawdown / peak) * 100 : 0;
    ulcerSqSum += depth * depth;
  }
  const bars = equity.length;
  const inMarket = equity.filter((_, i) => (positions[i] ?? 0) !== 0).length;
  return {
    trade_returns: tradeReturns,
    equity_returns: equityReturns,
    time_in_market: (inMarket / bars) * 100,
    pain_index: painSum / bars,
    ulcer_index: Math.sqrt(ulcerSqSum / bars),
  };
}

/**
 * Returns the alternating run-up and drawdown segments of the close
 * equity curve, as the engine's `periods`: each segment runs from one
 * extreme to the next extreme in the other direction. The first bar
 * anchors the first segment; flat stretches extend the segment they sit
 * in; a curve without movement has no segments.
 * @param times Bar starts.
 * @param equity Close equity.
 * @param capital Initial capital.
 * @return Segments, in curve order.
 */
function periods(
  times: readonly number[],
  equity: readonly number[],
  capital: number
): BacktestPeriod[] {
  const out: BacktestPeriod[] = [];
  if (equity.length < 2) return out;
  let dir = 0;
  let start = 0;
  let extreme = 0;
  let value = equity[0] ?? 0;
  const push = (up: boolean, from: number, to: number) => {
    const amount = (equity[to] ?? 0) - (equity[from] ?? 0);
    out.push({
      up,
      start_bar: from,
      end_bar: to,
      start_time_ms: times[from] ?? 0,
      end_time_ms: times[to] ?? 0,
      bars: to - from,
      amount,
      amount_pct: percentOf(amount, capital),
    });
  };
  for (let i = 1; i < equity.length; i += 1) {
    const v = equity[i] ?? 0;
    let reversed = false;
    if (dir === 0) {
      if (v !== value) {
        dir = v > value ? 1 : -1;
        extreme = i;
        value = v;
      }
    } else if (dir === 1) {
      if (v >= value) {
        extreme = i;
        value = v;
      } else {
        reversed = true;
      }
    } else if (v <= value) {
      extreme = i;
      value = v;
    } else {
      reversed = true;
    }
    if (reversed) {
      push(dir === 1, start, extreme);
      start = extreme;
      dir = -dir;
      extreme = i;
      value = v;
    }
  }
  if (dir !== 0) push(dir === 1, start, extreme);
  return out;
}

/**
 * Returns the drawdowns (`down`) or run-ups of a curve: the largest, the
 * average and the average length in bars, as the engine's `excursions`.
 * @param curve Close equity.
 * @param down Drawdowns when true, run-ups otherwise.
 * @return Largest, average and average bars.
 */
function excursions(
  curve: readonly number[],
  down: boolean
): {best: number; avg: number | null; bars: number | null} {
  let best = 0;
  const sizes: number[] = [];
  const lengths: number[] = [];
  let anchor = Number.NaN;
  let start = 0;
  let current = 0;
  curve.forEach((value, i) => {
    const fresh =
      Number.isNaN(anchor) || (down ? value >= anchor : value <= anchor);
    if (fresh) {
      if (current > 0) {
        sizes.push(current);
        lengths.push(i - start);
      }
      anchor = value;
      start = i;
      current = 0;
    } else {
      const distance = down ? anchor - value : value - anchor;
      current = Math.max(current, distance);
      best = Math.max(best, distance);
    }
  });
  if (current > 0) {
    sizes.push(current);
    lengths.push(curve.length - start);
  }
  return {best, avg: mean(sizes), bars: mean(lengths)};
}

/**
 * Returns the percent size of the largest drawdown or run-up from
 * `capital`, of the peak (trough) it started from.
 * @param capital Initial capital.
 * @param curve Close equity.
 * @param down Drawdown when true.
 * @return Percent.
 */
function largestMovePct(
  capital: number,
  curve: readonly number[],
  down: boolean
): number {
  let anchor = capital;
  let best = 0;
  let pct = 0;
  for (const value of curve) {
    anchor = down ? Math.max(anchor, value) : Math.min(anchor, value);
    const distance = down ? anchor - value : value - anchor;
    if (distance > best && anchor > 0) {
      best = distance;
      pct = (distance / anchor) * 100;
    }
  }
  return pct;
}

/**
 * Returns the monthly returns of an equity curve (UTC calendar months).
 * @param times Bar starts.
 * @param equity Close equity.
 * @return Returns as fractions.
 */
function monthlyReturns(
  times: readonly number[],
  equity: readonly number[]
): number[] {
  const ends: number[] = [];
  let last: number | null = null;
  times.forEach((time, i) => {
    const date = new Date(time);
    const month = date.getUTCFullYear() * 12 + date.getUTCMonth();
    const value = equity[i] ?? 0;
    if (month !== last) {
      ends.push(value);
      last = month;
    } else {
      ends[ends.length - 1] = value;
    }
  });
  const out: number[] = [];
  for (let i = 1; i < ends.length; i += 1) {
    const before = ends[i - 1] ?? 0;
    out.push(before !== 0 ? (ends[i] ?? 0) / before - 1 : 0);
  }
  return out;
}

/**
 * Returns the Sharpe and Sortino ratios of monthly returns.
 * @param returns Monthly returns.
 * @param riskFreeRate Annual risk-free rate in percent.
 * @return Sharpe and Sortino, null with fewer than two months.
 */
function sharpeSortino(
  returns: readonly number[],
  riskFreeRate: number
): {sharpe: number | null; sortino: number | null} {
  if (returns.length < 2) return {sharpe: null, sortino: null};
  const rf = riskFreeRate / 100 / 12;
  const n = returns.length;
  const avg = returns.reduce((sum, x) => sum + x, 0) / n;
  const deviation = Math.sqrt(
    returns.reduce((sum, x) => sum + (x - avg) ** 2, 0) / n
  );
  const downside = Math.sqrt(
    returns.reduce((sum, x) => sum + Math.min(0, x - rf) ** 2, 0) / n
  );
  const excess = avg - rf;
  return {
    sharpe: deviation > 0 ? excess / deviation : null,
    sortino: downside > 0 ? excess / downside : null,
  };
}

/**
 * Builds the Strategy Report of a finished DEMO broker run.
 * @param broker Broker after the last bar.
 * @param bars Bars of the run.
 * @param context Symbol, timeframe and inputs.
 * @return Report.
 */
function buildReport(
  broker: DemoBroker,
  bars: readonly DemoStrategyBar[],
  context: DemoReportContext
): BacktestReport {
  const props = broker.props;
  const capital = props.initial_capital;
  const n = Math.min(bars.length, broker.equity.length);
  const lastClose = n ? (bars[n - 1]?.close ?? 0) : 0;
  const trades = broker.trades;
  const openOf = (long: boolean | null) =>
    broker.lots
      .filter(lot => long === null || lot.long === long)
      .reduce(
        (acc, lot) => ({
          pnl: acc.pnl + lotProfit(lot, lastClose) - lot.commission,
          count: acc.count + 1,
        }),
        {pnl: 0, count: 0}
      );
  const openAll = openOf(null);
  const positions = broker.position.slice(0, n);
  const all = sideStats(trades, capital, positions, openAll);
  const net = all.net_profit;
  // Intrabar drawdown and run-up from closed-trade equity's peak.
  let closed = capital;
  let peak = capital;
  let trough = capital;
  let dd = {value: 0, pct: 0};
  let ru = {value: 0, pct: 0};
  const see = (worst: number, best: number, commission: number) => {
    const low = closed + worst - commission;
    const high = closed + best - commission;
    if (peak - low > dd.value && peak > 0) {
      dd = {value: peak - low, pct: ((peak - low) / peak) * 100};
    }
    if (high - trough > ru.value && trough > 0) {
      ru = {value: high - trough, pct: ((high - trough) / trough) * 100};
    }
  };
  for (const trade of trades) {
    see(trade.drawdown, trade.runup, trade.entryCommission);
    closed += trade.pnl;
    peak = Math.max(peak, closed);
    trough = Math.min(trough, closed);
  }
  for (const lot of broker.lots) {
    see(
      Math.min(0, lotProfit(lot, lot.long ? lot.lo : lot.hi)),
      Math.max(0, lotProfit(lot, lot.long ? lot.hi : lot.lo)),
      lot.commission
    );
  }
  const equity = broker.equity.slice(0, n);
  const times = bars.slice(0, n).map(bar => bar.time_ms);
  const firstOpen = bars[0]?.open ?? 0;
  const buyHoldPct = firstOpen > 0 ? (lastClose / firstOpen - 1) * 100 : 0;
  const buyHold = firstOpen > 0 ? capital * (lastClose / firstOpen - 1) : 0;
  const {sharpe, sortino} = sharpeSortino(
    monthlyReturns(times, equity),
    props.risk_free_rate
  );
  const finalEquity = equity.at(-1) ?? capital;
  const days = n > 1 ? ((times[n - 1] ?? 0) - (times[0] ?? 0)) / 86_400_000 : 0;
  const down = excursions(equity, true);
  const up = excursions(equity, false);
  const marginAt = positions.map(
    (pos, i) =>
      (Math.abs(pos) *
        (bars[i]?.close ?? 0) *
        (pos > 0 ? props.margin_long : props.margin_short)) /
      100
  );
  const margins = marginAt.filter(margin => margin > 0);
  const maxMargin = margins.reduce((max, m) => Math.max(max, m), 0);
  const avgMarginUsed = mean(margins) ?? 0;
  // Average margin of a closed trade: the mean margin on the bars it was
  // in the market at a close (entry bar up to, not including, exit bar).
  let tradeMarginSum = 0;
  let tradeMarginCount = 0;
  for (const t of trades) {
    const sample = mean(marginAt.slice(t.entryBar, Math.min(t.exitBar, n - 1)));
    if (sample !== null) {
      tradeMarginSum += sample;
      tradeMarginCount += 1;
    }
  }
  const accountSize = dd.value + Math.min(maxMargin, capital);
  const largestLoss = all.largest_loss;
  // A trade's commission enters equity at its exit bar; the gross curve
  // adds the closed trades' commissions back.
  const commissionByBar = Array.from({length: n}, () => 0);
  for (const t of trades) {
    const index = Math.min(t.exitBar, Math.max(n - 1, 0));
    commissionByBar[index] = (commissionByBar[index] ?? 0) + t.commission;
  }
  let running = capital;
  let peakBar = 0;
  let commissions = 0;
  const equityPoints: BacktestEquityPoint[] = equity.map((value, i) => {
    if (value > running) {
      running = value;
      peakBar = i;
    }
    commissions += commissionByBar[i] ?? 0;
    const drawdown = Math.max(0, running - value);
    return {
      time_ms: times[i] ?? 0,
      equity: value,
      gross_equity: value + commissions,
      equity_lo: broker.equityLo[i] ?? value,
      equity_hi: broker.equityHi[i] ?? value,
      drawdown,
      drawdown_pct: percentOf(drawdown, running),
      buy_hold_equity:
        firstOpen > 0 ? (capital * (bars[i]?.close ?? 0)) / firstOpen : capital,
      position: positions[i] ?? 0,
    };
  });
  const periodList = periods(times, equity, capital);
  const downLengths = periodList.filter(p => !p.up).map(p => p.bars);
  const lastValue = equity.at(-1);
  const currentDrawdown =
    lastValue === undefined ? 0 : Math.max(0, running - lastValue);
  const currentDrawdownBars =
    lastValue !== undefined && lastValue < running && n > 0
      ? n - 1 - peakBar
      : 0;
  return {
    initial_capital: capital,
    all,
    long: sideStats(
      trades.filter(t => t.long),
      capital,
      positions.filter(p => p > 0),
      openOf(true)
    ),
    short: sideStats(
      trades.filter(t => !t.long),
      capital,
      positions.filter(p => p < 0),
      openOf(false)
    ),
    open_pnl_pct: percentOf(openAll.pnl, capital),
    buy_hold_pnl: buyHold,
    buy_hold_pct: buyHoldPct,
    outperformance: net - buyHold,
    sharpe,
    sortino,
    cagr:
      days > 0 && finalEquity > 0 && capital > 0
        ? ((finalEquity / capital) ** (365 / days) - 1) * 100
        : null,
    account_size_required: accountSize,
    return_on_account_size: ratio(net * 100, accountSize),
    net_profit_pct_of_largest_loss:
      largestLoss === null ? null : ratio(net * 100, Math.abs(largestLoss)),
    avg_margin_used: avgMarginUsed,
    max_margin_used: maxMargin,
    margin_efficiency: ratio(net * 100, maxMargin),
    margin_calls: 0,
    liquidated_volume: 0,
    largest_liquidated_volume: 0,
    avg_margin_per_trade:
      tradeMarginCount > 0 ? tradeMarginSum / tradeMarginCount : null,
    avg_profit_per_unit_margin: ratio(net, avgMarginUsed),
    max_drawdown: down.best,
    max_drawdown_pct: largestMovePct(capital, equity, true),
    max_drawdown_intrabar: dd.value,
    max_drawdown_intrabar_pct: dd.pct,
    avg_drawdown: down.avg,
    avg_drawdown_bars: down.bars,
    max_runup: up.best,
    max_runup_pct: largestMovePct(capital, equity, false),
    max_runup_intrabar: ru.value,
    max_runup_intrabar_pct: ru.pct,
    avg_runup: up.avg,
    avg_runup_bars: up.bars,
    return_of_max_drawdown: ratio(net, down.best),
    periods: periodList,
    drawdown_periods: downLengths.length,
    longest_drawdown_bars: downLengths.length ? Math.max(...downLengths) : null,
    current_drawdown: currentDrawdown,
    current_drawdown_pct: percentOf(currentDrawdown, running),
    current_drawdown_bars: currentDrawdownBars,
    equity: equityPoints,
    trades: tradeRows(broker, lastClose, capital),
    streaks: streaks(trades),
    time_patterns: timePatterns(trades),
    signals: signals(trades),
    monte_carlo: monteCarlo(trades, capital),
    rolling: rolling(trades, equity, times, capital),
    seasonality: seasonality(trades),
    outcomes: outcomes(trades, equity, positions, capital),
    // The DEMO run names no benchmark symbol, so the engine reports none.
    benchmark: null,
    properties: {
      symbol: context.symbol,
      timeframe: context.timeframe,
      bars: n,
      first_bar_time_ms: times[0] ?? null,
      last_bar_time_ms: times.at(-1) ?? null,
      first_trade_time_ms: broker.fills[0]?.time_ms ?? null,
      last_trade_time_ms: broker.fills.at(-1)?.time_ms ?? null,
      inputs: context.inputs.map(input => ({...input})),
      props: {...props},
    },
  };
}

/**
 * Builds the List of trades: closed trades, then open ones at the last
 * close, with cumulative profit.
 * @param broker Broker after the last bar.
 * @param lastClose Last close.
 * @param capital Initial capital.
 * @return Rows.
 */
function tradeRows(
  broker: DemoBroker,
  lastClose: number,
  capital: number
): BacktestTradeRow[] {
  let cumulative = 0;
  const rows: BacktestTradeRow[] = [];
  const push = (
    row: Omit<BacktestTradeRow, 'number' | 'cum_profit' | 'cum_profit_pct'>
  ) => {
    cumulative += row.profit;
    rows.push({
      ...row,
      number: rows.length + 1,
      cum_profit: cumulative,
      cum_profit_pct: percentOf(cumulative, capital),
    });
  };
  for (const t of broker.trades) {
    const value = t.qty * t.entryPrice;
    push({
      long: t.long,
      qty: t.qty,
      entry_id: t.entryId,
      entry_signal: t.entrySignal,
      entry_bar: t.entryBar,
      entry_time_ms: t.entryTime,
      entry_price: t.entryPrice,
      exit_id: t.exitId,
      exit_signal: t.exitSignal,
      exit_bar: t.exitBar,
      exit_time_ms: t.exitTime,
      exit_price: t.exitPrice,
      profit: t.pnl,
      profit_pct: percentOf(t.pnl, value),
      runup: t.runup,
      runup_pct: percentOf(t.runup, value),
      drawdown: t.drawdown,
      drawdown_pct: percentOf(t.drawdown, value),
      open: false,
    });
  }
  for (const lot of broker.lots) {
    const value = lot.qty * lot.price;
    const profit = lotProfit(lot, lastClose) - lot.commission;
    const runup = Math.max(0, lotProfit(lot, lot.long ? lot.hi : lot.lo));
    const drawdown = Math.min(0, lotProfit(lot, lot.long ? lot.lo : lot.hi));
    push({
      long: lot.long,
      qty: lot.qty,
      entry_id: lot.id,
      entry_signal: lot.signal,
      entry_bar: lot.bar,
      entry_time_ms: lot.time,
      entry_price: lot.price,
      exit_id: null,
      exit_signal: null,
      exit_bar: null,
      exit_time_ms: null,
      exit_price: lastClose,
      profit,
      profit_pct: percentOf(profit, value),
      runup,
      runup_pct: percentOf(runup, value),
      drawdown,
      drawdown_pct: percentOf(drawdown, value),
      open: true,
    });
  }
  return rows;
}

/**
 * Returns a waiting market order in the contract's shape.
 * @param order Order placed on the last bar.
 * @param qty Contracts sized at placement.
 * @return Waiting order.
 */
function pendingOrder(order: DemoOrder, qty: number): BacktestOrder {
  return {
    id: order.id,
    kind: order.action === 'close' ? 'close' : 'entry',
    long: order.action === 'long',
    qty: order.action === 'close' ? null : qty,
    limit: null,
    stop: null,
    from_entry: '',
    qty_percent: 100,
    profit_ticks: null,
    loss_ticks: null,
    comment: order.comment ?? '',
    immediately: false,
    trail_points: null,
    trail_price: null,
    trail_offset: null,
    trail_best: null,
    comment_profit: '',
    comment_loss: '',
    comment_trailing: '',
    oca_name: '',
    oca_type: 'none',
    armed: false,
  };
}

/**
 * Runs a DEMO strategy over `bars` and returns its Strategy Report. The
 * strategy places market orders on each bar's close; they fill at the next
 * bar's open, or on that close with `process_orders_on_close`.
 * @param bars Closed bars, oldest first.
 * @param props Properties (see `demoProps`).
 * @param decide Orders the strategy places on bar `i`'s close.
 * @param context Symbol, timeframe and inputs for the Properties tab.
 * @return The report, every fill and the orders left waiting.
 */
export function runDemoStrategy(
  bars: readonly DemoStrategyBar[],
  props: BacktestProps,
  decide: (index: number) => readonly DemoOrder[],
  context: DemoReportContext
): StrategyReportOutput {
  const broker = new DemoBroker(props);
  let waiting: Array<{order: DemoOrder; qty: number}> = [];
  bars.forEach((bar, i) => {
    for (const {order, qty} of waiting) {
      broker.fill(order, qty, i, bar.time_ms, bar.open);
    }
    waiting = [];
    const placed = decide(i).map(order => ({
      order,
      qty: broker.defaultQty(bar.close),
    }));
    if (props.process_orders_on_close) {
      for (const {order, qty} of placed) {
        broker.fill(order, qty, i, bar.time_ms, bar.close);
      }
    } else waiting = placed;
    broker.mark(bar);
  });
  return {
    report: buildReport(broker, bars, context),
    fills: broker.fills,
    pending: waiting.map(({order, qty}) => pendingOrder(order, qty)),
  };
}
