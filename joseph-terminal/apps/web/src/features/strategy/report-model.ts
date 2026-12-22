/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The Strategy Report's view model: reading a run's report
 * (`StrategyReportOutput`), formatting its money, percentages and ratios,
 * the rows of the Metrics tab's sections (Returns, Benchmarking,
 * Risk-adjusted, Trades analysis, run-ups and drawdowns, Capital
 * efficiency), the profit distribution, outcomes, streaks and time
 * patterns, the Trades tab's columns with its setup and sorting, the
 * CSV exports and the XLSX workbook. Numbers here are display values
 * only; nothing feeds an order path.
 */

import {
  isStrategyReport,
  type BacktestReport,
  type BacktestSideStats,
  type BacktestTimeBucket,
  type BacktestTradeRow,
  type ScriptResult,
  type StrategyReportOutput,
} from '@joseph/contracts';
import {getActiveIntlTag} from '@joseph/i18n';
import type {XlsxCell, XlsxSheet} from './xlsx';

/**
 * Returns a run's Strategy Report when it carries a valid one. Every
 * strategy (Pine, Python or Rust) returns it in `strategy`; Pine results
 * from before that field also had it in `pine.strategy`, which is read
 * when `strategy` is absent. A result without a report gives null.
 * @param result Run result, or null.
 * @return The validated report, or null.
 */
export function strategyReportOf(
  result: ScriptResult | null | undefined
): StrategyReportOutput | null {
  const candidate = result?.strategy ?? result?.pine?.strategy;
  return isStrategyReport(candidate) ? candidate : null;
}

/** Which forms of a money metric the report shows. */
export interface MetricDisplay {
  /** Show the amount in the account currency. */
  currency: boolean;
  /** Show the percentage beside it. */
  percent: boolean;
}

/** How a metric's number reads. */
export type MetricKind = 'money' | 'percent' | 'ratio' | 'count' | 'bars';

/** One cell of a metric table. */
export interface MetricCell {
  /** The value; null shows a dash. */
  value: number | null;
  /** Its percentage, for money metrics that have one. */
  pct?: number | null;
}

/** One row of a metric table. */
export interface MetricRow {
  /** Stable id (used by tests and CSV). */
  id: string;
  /** Row label as TradingView words it. */
  label: string;
  /** How the value reads. */
  kind: MetricKind;
  /** All, long and short cells; a single cell spans the row. */
  cells: MetricCell[];
}

/** Minus sign used in displayed numbers. */
const MINUS = '−';

/**
 * Formats a finite number with thousands separators.
 * @param value Number.
 * @param digits Fraction digits.
 * @param locale BCP-47 tag for grouping and decimals; defaults to the
 *     active interface locale.
 * @return Text with a typographic minus.
 */
export function formatNumber(
  value: number,
  digits: number,
  locale = getActiveIntlTag()
): string {
  const text = new Intl.NumberFormat(locale, {
    minimumFractionDigits: digits,
    maximumFractionDigits: digits,
  }).format(Math.abs(value));
  const zero = Number(Math.abs(value).toFixed(digits)) === 0;
  return value < 0 && !zero ? `${MINUS}${text}` : text;
}

/**
 * Formats a money value with the account currency.
 * @param value Amount, or null.
 * @param currency Currency code, or an empty string when unknown.
 * @return Text such as `1,234.56 USD`, or an em dash.
 */
export function formatMoney(
  value: number | null | undefined,
  currency: string
): string {
  if (value === null || value === undefined || !Number.isFinite(value)) {
    return '—';
  }
  const text = formatNumber(value, 2);
  return currency ? `${text} ${currency}` : text;
}

/**
 * Formats a percentage.
 * @param value Percent, or null.
 * @param digits Fraction digits.
 * @return Text such as `12.35%`, or an em dash.
 */
export function formatPercent(
  value: number | null | undefined,
  digits = 2
): string {
  if (value === null || value === undefined || !Number.isFinite(value)) {
    return '—';
  }
  return `${formatNumber(value, digits)}%`;
}

/**
 * Formats a plain number (ratios, counts, bars, contracts).
 * @param value Number, or null.
 * @param digits Fraction digits.
 * @return Text, or an em dash.
 */
export function formatPlain(
  value: number | null | undefined,
  digits: number
): string {
  if (value === null || value === undefined || !Number.isFinite(value)) {
    return '—';
  }
  return formatNumber(value, digits);
}

/**
 * Formats a contract quantity with up to eight decimals, trailing zeros
 * dropped.
 * @param value Contracts.
 * @param locale BCP-47 tag for grouping and decimals; defaults to the
 *     active interface locale.
 * @return Text.
 */
export function formatQty(value: number, locale = getActiveIntlTag()): string {
  if (!Number.isFinite(value)) return '—';
  const text = new Intl.NumberFormat(locale, {
    maximumFractionDigits: 8,
  }).format(Math.abs(value));
  return value < 0 ? `${MINUS}${text}` : text;
}

/**
 * Formats one metric cell for the report's money and percent toggles.
 * @param cell Value and percentage.
 * @param kind How the value reads.
 * @param display Which forms of money metrics show.
 * @param currency Account currency code.
 * @return Lines to show: the amount and/or its percentage.
 */
export function formatCell(
  cell: MetricCell,
  kind: MetricKind,
  display: MetricDisplay,
  currency: string
): string[] {
  switch (kind) {
    case 'money': {
      const lines: string[] = [];
      if (display.currency || cell.pct === undefined) {
        lines.push(formatMoney(cell.value, currency));
      }
      if (display.percent && cell.pct !== undefined) {
        lines.push(formatPercent(cell.pct));
      }
      return lines;
    }
    case 'percent':
      return [formatPercent(cell.value)];
    case 'ratio':
      return [formatPlain(cell.value, 3)];
    case 'count':
      return [formatPlain(cell.value, 0)];
    case 'bars':
      return [formatPlain(cell.value, 0)];
    default:
      return [formatPlain(cell.value, 2)];
  }
}

/**
 * Returns the account currency the report's money is in.
 * @param report Report.
 * @param fallback The symbol's currency when the strategy sets none.
 * @return Currency code, possibly empty.
 */
export function reportCurrency(
  report: BacktestReport,
  fallback: string
): string {
  return report.properties.props.currency ?? fallback;
}

/**
 * Builds a three-column row from one field of each side.
 * @param report Report.
 * @param id Row id.
 * @param label Label.
 * @param kind How the value reads.
 * @param value Reads the value of a side.
 * @param pct Reads the percentage of a side, when the row has one.
 * @return Row with All, Long and Short cells.
 */
function sideRow(
  report: BacktestReport,
  id: string,
  label: string,
  kind: MetricKind,
  value: (side: BacktestSideStats) => number | null,
  pct?: (side: BacktestSideStats) => number | null
): MetricRow {
  return {
    id,
    label,
    kind,
    cells: [report.all, report.long, report.short].map(side => ({
      value: value(side),
      ...(pct ? {pct: pct(side)} : {}),
    })),
  };
}

/**
 * Builds a row that only has an All value (Long and Short stay blank).
 * @param id Row id.
 * @param label Label.
 * @param kind How the value reads.
 * @param value Value.
 * @param pct Percentage, for money rows that have one.
 * @return Row with one cell.
 */
function allRow(
  id: string,
  label: string,
  kind: MetricKind,
  value: number | null,
  pct?: number | null
): MetricRow {
  return {
    id,
    label,
    kind,
    cells: [{value, ...(pct === undefined ? {} : {pct})}],
  };
}

/**
 * Returns the headline metrics of the Overview tab.
 * @param report Report.
 * @return Rows with a single cell each.
 */
export function overviewRows(report: BacktestReport): MetricRow[] {
  const one = (
    id: string,
    label: string,
    kind: MetricKind,
    value: number | null,
    pct?: number | null
  ): MetricRow => ({
    id,
    label,
    kind,
    cells: [{value, ...(pct === undefined ? {} : {pct})}],
  });
  return [
    one(
      'net_profit',
      'Total P&L',
      'money',
      report.all.net_profit,
      report.all.net_profit_pct
    ),
    one(
      'max_drawdown',
      'Max equity drawdown',
      'money',
      report.max_drawdown_intrabar,
      report.max_drawdown_intrabar_pct
    ),
    one('total_trades', 'Total trades', 'count', report.all.total_trades),
    one(
      'percent_profitable',
      'Profitable trades',
      'percent',
      report.all.percent_profitable
    ),
    one('profit_factor', 'Profit factor', 'ratio', report.all.profit_factor),
  ];
}

/** Which side's columns a metric table shows. */
export type MetricSide = 'all' | 'long' | 'short';

/**
 * Returns the column indexes a metric table shows for a side.
 * @param side Side.
 * @return Indexes: 0 All, 1 Long, 2 Short; all three for `all`, one for
 *     a single side.
 */
export function sideColumns(side: MetricSide): number[] {
  return side === 'all' ? [0, 1, 2] : [side === 'long' ? 1 : 2];
}

/** Header labels of the three side columns, TradingView's words. */
export const SIDE_LABELS: readonly string[] = ['All', 'Long', 'Short'];

/**
 * Returns the expected payoff of a side, TradingView's formula:
 * (% winning trades × avg winning trade) + (% losing trades × avg
 * losing trade), in the account currency. Null without trades.
 * @param side Side statistics.
 * @return Expected payoff per trade, or null.
 */
export function expectedPayoff(side: BacktestSideStats): number | null {
  if (!side.total_trades) return null;
  const winShare = side.winners / side.total_trades;
  const lossShare = side.losers / side.total_trades;
  return winShare * (side.avg_win ?? 0) + lossShare * (side.avg_loss ?? 0);
}

/**
 * Returns the Returns section: the run's profit structure per side —
 * initial capital, open, net and gross profit and loss, profit factor,
 * commissions, the expected payoff and the average trade.
 * @param report Report.
 * @return Rows with All, Long and Short cells.
 */
export function returnsRows(report: BacktestReport): MetricRow[] {
  return [
    allRow(
      'initial_capital',
      'Initial capital',
      'money',
      report.initial_capital
    ),
    sideRow(
      report,
      'net_profit',
      'Net profit',
      'money',
      s => s.net_profit,
      s => s.net_profit_pct
    ),
    sideRow(
      report,
      'gross_profit',
      'Gross profit',
      'money',
      s => s.gross_profit,
      s => s.gross_profit_pct
    ),
    sideRow(
      report,
      'gross_loss',
      'Gross loss',
      'money',
      s => s.gross_loss,
      s => s.gross_loss_pct
    ),
    sideRow(
      report,
      'commission',
      'Commission paid',
      'money',
      s => s.commission
    ),
    sideRow(
      report,
      'open_pnl',
      'Open P&L',
      'money',
      s => s.open_pnl,
      s =>
        report.initial_capital ? (s.open_pnl / report.initial_capital) * 100 : 0
    ),
    sideRow(
      report,
      'profit_factor',
      'Profit factor',
      'ratio',
      s => s.profit_factor
    ),
    sideRow(report, 'expected_payoff', 'Expected payoff', 'money', s =>
      expectedPayoff(s)
    ),
    sideRow(
      report,
      'percent_profitable',
      'Percent profitable',
      'percent',
      s => s.percent_profitable
    ),
    sideRow(
      report,
      'avg_trade',
      'Avg P&L',
      'money',
      s => s.avg_trade,
      s => s.avg_trade_pct
    ),
    sideRow(
      report,
      'max_contracts',
      'Max contracts held',
      'ratio',
      s => s.max_contracts
    ),
    sideRow(report, 'open_trades', 'Open trades', 'count', s => s.open_trades),
  ];
}

/** The buy-and-hold benchmark's headline numbers. */
export interface BenchmarkSummary {
  /** Largest buy-and-hold equity over the run. */
  max: number;
  /** Smallest buy-and-hold equity over the run. */
  min: number;
  /** Buy-and-hold equity of the last bar. */
  current: number;
  /** Largest fall of the buy-and-hold curve from its peak. */
  maxDrawdown: number;
  /** Largest rise of the buy-and-hold curve from its trough. */
  maxRunup: number;
}

/**
 * Summarises the buy-and-hold equity curve: its max, min and current
 * equity and the curve's own largest drawdown and run-up.
 * @param report Report.
 * @return Summary; zeros when the report has no bars.
 */
export function benchmarkSummary(report: BacktestReport): BenchmarkSummary {
  let max = 0;
  let min = Number.POSITIVE_INFINITY;
  let peak = 0;
  let trough = 0;
  let maxDrawdown = 0;
  let maxRunup = 0;
  for (const point of report.equity) {
    const value = point.buy_hold_equity;
    max = Math.max(max, value);
    min = Math.min(min, value);
    peak = Math.max(peak, value);
    maxDrawdown = Math.max(maxDrawdown, peak - value);
    trough = Math.min(trough, value);
    maxRunup = Math.max(maxRunup, value - trough);
  }
  const last = report.equity.at(-1);
  return {
    max,
    min: Number.isFinite(min) ? min : 0,
    current: last?.buy_hold_equity ?? 0,
    maxDrawdown,
    maxRunup,
  };
}

/**
 * Returns the Benchmarking section: the strategy against the
 * buy-and-hold benchmark — returns, outperformance, and the largest
 * drawdown and run-up of each.
 * @param report Report.
 * @return Rows.
 */
export function benchmarkingRows(report: BacktestReport): MetricRow[] {
  const benchmark = benchmarkSummary(report);
  return [
    sideRow(
      report,
      'net_profit',
      'Net profit',
      'money',
      s => s.net_profit,
      s => s.net_profit_pct
    ),
    allRow(
      'buy_hold',
      'Buy & hold return',
      'money',
      report.buy_hold_pnl,
      report.buy_hold_pct
    ),
    allRow(
      'outperformance',
      'Strategy outperformance',
      'money',
      report.outperformance
    ),
    allRow(
      'max_drawdown',
      'Max equity drawdown',
      'money',
      report.max_drawdown_intrabar,
      report.max_drawdown_intrabar_pct
    ),
    allRow(
      'buy_hold_max_drawdown',
      'Buy & hold max drawdown',
      'money',
      benchmark.maxDrawdown
    ),
    allRow(
      'max_runup',
      'Max equity run-up',
      'money',
      report.max_runup_intrabar,
      report.max_runup_intrabar_pct
    ),
    allRow(
      'buy_hold_max_runup',
      'Buy & hold max run-up',
      'money',
      benchmark.maxRunup
    ),
    allRow('buy_hold_max', 'Buy & hold max equity', 'money', benchmark.max),
    allRow('buy_hold_min', 'Buy & hold min equity', 'money', benchmark.min),
    allRow(
      'buy_hold_current',
      'Buy & hold current equity',
      'money',
      benchmark.current
    ),
  ];
}

/**
 * Returns the Risk-adjusted performance section: the ratios that carry
 * the risk-free rate and the return of the drawdown.
 * @param report Report.
 * @return Rows.
 */
export function riskAdjustedRows(report: BacktestReport): MetricRow[] {
  return [
    allRow('sharpe', 'Sharpe ratio', 'ratio', report.sharpe),
    allRow('sortino', 'Sortino ratio', 'ratio', report.sortino),
    allRow(
      'risk_free_rate',
      'Risk-free rate',
      'percent',
      report.properties.props.risk_free_rate
    ),
    allRow('cagr', 'CAGR', 'percent', report.cagr),
    allRow(
      'return_on_capital',
      'Return on initial capital',
      'percent',
      report.all.net_profit_pct
    ),
    allRow(
      'return_of_max_drawdown',
      'Return of max drawdown',
      'ratio',
      report.return_of_max_drawdown
    ),
    allRow(
      'return_on_account_size',
      'Return on account size required',
      'percent',
      report.return_on_account_size
    ),
  ];
}

/**
 * Returns the Trades analysis tab: All, Long and Short columns.
 * @param report Report.
 * @return Rows.
 */
export function tradesAnalysisRows(report: BacktestReport): MetricRow[] {
  return [
    sideRow(
      report,
      'total_trades',
      'Total trades',
      'count',
      s => s.total_trades
    ),
    sideRow(report, 'winners', 'Winning trades', 'count', s => s.winners),
    sideRow(report, 'losers', 'Losing trades', 'count', s => s.losers),
    sideRow(report, 'even', 'Even trades', 'count', s => s.even),
    sideRow(
      report,
      'percent_profitable',
      'Percent profitable',
      'percent',
      s => s.percent_profitable
    ),
    sideRow(
      report,
      'avg_trade',
      'Avg P&L',
      'money',
      s => s.avg_trade,
      s => s.avg_trade_pct
    ),
    sideRow(
      report,
      'avg_win',
      'Avg winning trade',
      'money',
      s => s.avg_win,
      s => s.avg_win_pct
    ),
    sideRow(
      report,
      'avg_loss',
      'Avg losing trade',
      'money',
      s => s.avg_loss,
      s => s.avg_loss_pct
    ),
    sideRow(
      report,
      'win_loss_ratio',
      'Ratio avg win / avg loss',
      'ratio',
      s => s.win_loss_ratio
    ),
    sideRow(
      report,
      'largest_win',
      'Largest winning trade',
      'money',
      s => s.largest_win,
      s => s.largest_win_pct
    ),
    sideRow(
      report,
      'largest_win_pct_of_gross',
      'Largest winner as % of gross profit',
      'percent',
      s => s.largest_win_pct_of_gross
    ),
    sideRow(
      report,
      'largest_loss',
      'Largest losing trade',
      'money',
      s => s.largest_loss,
      s => s.largest_loss_pct
    ),
    sideRow(
      report,
      'largest_loss_pct_of_gross',
      'Largest loser as % of gross loss',
      'percent',
      s => s.largest_loss_pct_of_gross
    ),
    sideRow(
      report,
      'avg_bars',
      'Avg # bars in trades',
      'bars',
      s => s.avg_bars
    ),
    sideRow(
      report,
      'avg_bars_win',
      'Avg # bars in winning trades',
      'bars',
      s => s.avg_bars_win
    ),
    sideRow(
      report,
      'avg_bars_loss',
      'Avg # bars in losing trades',
      'bars',
      s => s.avg_bars_loss
    ),
  ];
}

/** One bar of the profit structure. */
export interface StructureBar {
  /** Stable id. */
  id: string;
  /** Label. */
  label: string;
  /** Amount in the account currency. */
  value: number;
  /** `value` in percent of the initial capital, or null. */
  pct: number | null;
}

/**
 * Returns the profit structure of the run — TradingView's Overview
 * bars: gross profit, gross loss, commissions, open P&L and the net
 * result.
 * @param report Report.
 * @return Bars in TradingView's order.
 */
export function profitStructure(report: BacktestReport): StructureBar[] {
  const side = report.all;
  const pct = (value: number) =>
    report.initial_capital ? (value / report.initial_capital) * 100 : null;
  return [
    {
      id: 'gross_profit',
      label: 'Gross profit',
      value: side.gross_profit,
      pct: pct(side.gross_profit),
    },
    {
      id: 'gross_loss',
      label: 'Gross loss',
      value: side.gross_loss,
      pct: pct(side.gross_loss),
    },
    {
      id: 'commission',
      label: 'Commissions',
      value: side.commission,
      pct: pct(side.commission),
    },
    {
      id: 'open_pnl',
      label: 'Open P&L',
      value: side.open_pnl,
      pct: pct(side.open_pnl),
    },
    {
      id: 'net_profit',
      label: 'Net profit',
      value: side.net_profit,
      pct: pct(side.net_profit),
    },
  ];
}

/** One bucket of the profit distribution. */
export interface HistogramBucket {
  /** Lower edge, inclusive. */
  from: number;
  /** Upper edge, exclusive (the last bucket includes it). */
  to: number;
  /** Trades whose profit falls in the bucket. */
  count: number;
}

/** The trades' profit distribution. */
export interface ProfitHistogram {
  /** Buckets from the smallest to the largest profit. */
  buckets: HistogramBucket[];
  /** Average winning trade, or null without winners. */
  avgWin: number | null;
  /** Average losing trade, or null without losers. */
  avgLoss: number | null;
  /** Largest winning trade, or null without winners. */
  largestWin: number | null;
  /** Largest losing trade, or null without losers. */
  largestLoss: number | null;
}

/**
 * Buckets the trades' profits into `count` equal bins for the
 * distribution histogram, and returns the average and largest win and
 * loss as the chart's markers.
 * @param trades Report trades.
 * @param count Buckets wanted; never fewer than one.
 * @return Histogram; empty buckets without trades.
 */
export function profitHistogram(
  trades: readonly BacktestTradeRow[],
  count = 12
): ProfitHistogram {
  const profits = trades.map(trade => trade.profit);
  let avgWin: number | null = null;
  let avgLoss: number | null = null;
  let largestWin: number | null = null;
  let largestLoss: number | null = null;
  if (!profits.length) {
    return {buckets: [], avgWin, avgLoss, largestWin, largestLoss};
  }
  const winners = trades.filter(trade => trade.profit > 0);
  const losers = trades.filter(trade => trade.profit < 0);
  if (winners.length) {
    avgWin =
      winners.reduce((sum, trade) => sum + trade.profit, 0) / winners.length;
    largestWin = Math.max(...winners.map(trade => trade.profit));
  }
  if (losers.length) {
    avgLoss =
      losers.reduce((sum, trade) => sum + trade.profit, 0) / losers.length;
    largestLoss = Math.min(...losers.map(trade => trade.profit));
  }
  const min = Math.min(...profits);
  const max = Math.max(...profits);
  const bins = Math.max(1, Math.min(count, profits.length));
  const width = (max - min) / bins || 1;
  const buckets: HistogramBucket[] = Array.from({length: bins}, (_, i) => ({
    from: min + i * width,
    to: min + (i + 1) * width,
    count: 0,
  }));
  for (const profit of profits) {
    const index = Math.min(bins - 1, Math.floor((profit - min) / width));
    const bucket = buckets[Math.max(0, index)];
    if (bucket) bucket.count += 1;
  }
  return {buckets, avgWin, avgLoss, largestWin, largestLoss};
}

/** The trades' outcome counts. */
export interface OutcomeCounts {
  /** Trades that ended in profit. */
  winners: number;
  /** Trades that ended in a loss. */
  losers: number;
  /** Trades that ended even. */
  even: number;
  /** All trades. */
  total: number;
}

/**
 * Returns the winners, losers and breakevens of a side, for the
 * outcomes donut.
 * @param side Side statistics.
 * @return Counts.
 */
export function outcomeCounts(side: BacktestSideStats): OutcomeCounts {
  return {
    winners: side.winners,
    losers: side.losers,
    even: side.even,
    total: side.total_trades,
  };
}

/** The run's streaks. */
export interface StreakSummary {
  /** Consecutive wins at the longest. */
  winCount: number;
  /** Amount of the longest winning streak. */
  winAmount: number;
  /** Consecutive losses at the longest. */
  lossCount: number;
  /** Amount of the longest losing streak. */
  lossAmount: number;
  /** Current streak: positive after wins, negative after losses. */
  current: number;
}

/**
 * Returns the run's streaks: the longest winning and losing streaks by
 * count and amount, and the current one.
 * @param report Report.
 * @return Streak summary.
 */
export function streakSummary(report: BacktestReport): StreakSummary {
  return {
    winCount: report.streaks.longest_win_count,
    winAmount: report.streaks.longest_win_amount,
    lossCount: report.streaks.longest_loss_count,
    lossAmount: report.streaks.longest_loss_amount,
    current: report.streaks.current,
  };
}

/** The dimension of the time-pattern table. */
export type TimeDimension = 'hour' | 'weekday' | 'month';

/** Weekday labels, index 0 = Sunday (the engine's key). */
export const WEEKDAYS: readonly string[] = [
  'Sunday',
  'Monday',
  'Tuesday',
  'Wednesday',
  'Thursday',
  'Friday',
  'Saturday',
];

/** Month labels, index 0 = January (the engine's keys are 1-based). */
export const MONTHS: readonly string[] = [
  'January',
  'February',
  'March',
  'April',
  'May',
  'June',
  'July',
  'August',
  'September',
  'October',
  'November',
  'December',
];

/**
 * Returns the label of a time bucket's key.
 * @param dimension Dimension.
 * @param key Bucket key (hour 0-23, weekday 0-6 Sunday first, month 1-12).
 * @return Label such as `08:00`, `Sunday` or `March`.
 */
export function timeBucketLabel(dimension: TimeDimension, key: number): string {
  if (dimension === 'hour') return `${String(key).padStart(2, '0')}:00`;
  if (dimension === 'weekday') return WEEKDAYS[key] ?? String(key);
  return MONTHS[key - 1] ?? String(key);
}

/**
 * Returns the time-pattern buckets of one dimension.
 * @param report Report.
 * @param dimension Dimension.
 * @return Buckets; empty when the dimension has none.
 */
export function timeBuckets(
  report: BacktestReport,
  dimension: TimeDimension
): BacktestTimeBucket[] {
  return report.time_patterns[dimension];
}

/**
 * Returns the bucket with the largest net profit (the "best" bucket),
 * skipping empty ones.
 * @param buckets Buckets.
 * @return Best bucket, or null without any trades.
 */
export function bestTimeBucket(
  buckets: readonly BacktestTimeBucket[]
): BacktestTimeBucket | null {
  let best: BacktestTimeBucket | null = null;
  for (const bucket of buckets) {
    if (!bucket.trades) continue;
    if (!best || bucket.net_profit > best.net_profit) best = bucket;
  }
  return best;
}

/**
 * Returns the Equity run-ups and drawdowns section: the largest,
 * average and current excursions of the equity curve and their
 * durations.
 * @param report Report.
 * @return Rows.
 */
export function excursionRows(report: BacktestReport): MetricRow[] {
  return [
    allRow(
      'max_runup_intrabar',
      'Max equity run-up (intrabar)',
      'money',
      report.max_runup_intrabar,
      report.max_runup_intrabar_pct
    ),
    allRow(
      'max_runup',
      'Max equity run-up (close-to-close)',
      'money',
      report.max_runup,
      report.max_runup_pct
    ),
    allRow('avg_runup', 'Avg equity run-up', 'money', report.avg_runup),
    allRow(
      'avg_runup_bars',
      'Avg equity run-up duration (bars)',
      'bars',
      report.avg_runup_bars
    ),
    allRow(
      'max_drawdown_intrabar',
      'Max equity drawdown (intrabar)',
      'money',
      report.max_drawdown_intrabar,
      report.max_drawdown_intrabar_pct
    ),
    allRow(
      'max_drawdown',
      'Max equity drawdown (close-to-close)',
      'money',
      report.max_drawdown,
      report.max_drawdown_pct
    ),
    allRow('avg_drawdown', 'Avg equity drawdown', 'money', report.avg_drawdown),
    allRow(
      'avg_drawdown_bars',
      'Avg equity drawdown duration (bars)',
      'bars',
      report.avg_drawdown_bars
    ),
    allRow(
      'current_drawdown',
      'Current drawdown',
      'money',
      report.current_drawdown,
      report.current_drawdown_pct
    ),
    allRow(
      'current_drawdown_bars',
      'Current drawdown duration (bars)',
      'bars',
      report.current_drawdown_bars
    ),
    allRow(
      'longest_drawdown_bars',
      'Longest drawdown (bars)',
      'bars',
      report.longest_drawdown_bars
    ),
    allRow(
      'drawdown_periods',
      'Drawdown periods',
      'count',
      report.drawdown_periods
    ),
  ];
}

/** One run-up or drawdown period as a table row. */
export interface PeriodRow {
  /** Stable id. */
  id: string;
  /** True when the equity curve rose over the period. */
  up: boolean;
  /** Bars the period spans. */
  bars: number;
  /** Amount of the move. */
  amount: number;
  /** `amount` in percent of the initial capital. */
  amountPct: number;
  /** Start time, UTC ms. */
  startMs: number;
  /** End time, UTC ms. */
  endMs: number;
}

/**
 * Returns the equity curve's run-up and drawdown periods as rows, in
 * the curve's order.
 * @param report Report.
 * @return Rows.
 */
export function periodRows(report: BacktestReport): PeriodRow[] {
  return report.periods.map((period, i) => ({
    id: `period-${i}`,
    up: period.up,
    bars: period.bars,
    amount: period.amount,
    amountPct: period.amount_pct,
    startMs: period.start_time_ms,
    endMs: period.end_time_ms,
  }));
}

/**
 * Returns the Capital efficiency section: what the run earns on the
 * capital and margin it needs.
 * @param report Report.
 * @return Rows.
 */
export function capitalEfficiencyRows(report: BacktestReport): MetricRow[] {
  return [
    allRow('cagr', 'CAGR', 'percent', report.cagr),
    allRow(
      'return_on_capital',
      'Return on initial capital',
      'percent',
      report.all.net_profit_pct
    ),
    allRow(
      'account_size_required',
      'Account size required',
      'money',
      report.account_size_required
    ),
    allRow(
      'return_on_account_size',
      'Return on account size required',
      'percent',
      report.return_on_account_size
    ),
    allRow(
      'net_profit_pct_of_largest_loss',
      'Net profit as % of largest loss',
      'percent',
      report.net_profit_pct_of_largest_loss
    ),
    allRow('margin_calls', 'Margin calls', 'count', report.margin_calls),
    allRow(
      'liquidated_volume',
      'Liquidated contracts',
      'ratio',
      report.liquidated_volume
    ),
    allRow(
      'largest_liquidated_volume',
      'Largest liquidation (contracts)',
      'ratio',
      report.largest_liquidated_volume
    ),
  ];
}

/**
 * Returns the Margin usage table of the Capital efficiency section.
 * @param report Report.
 * @return Rows.
 */
export function marginRows(report: BacktestReport): MetricRow[] {
  return [
    allRow(
      'avg_margin_used',
      'Avg margin used',
      'money',
      report.avg_margin_used
    ),
    allRow(
      'max_margin_used',
      'Max margin used',
      'money',
      report.max_margin_used
    ),
    allRow(
      'avg_margin_per_trade',
      'Avg margin per trade',
      'money',
      report.avg_margin_per_trade
    ),
    allRow(
      'avg_profit_per_unit_margin',
      'Avg profit per unit margin',
      'ratio',
      report.avg_profit_per_unit_margin
    ),
    allRow(
      'margin_efficiency',
      'Margin efficiency',
      'percent',
      report.margin_efficiency
    ),
  ];
}

/** One row of the List of trades as the table shows it. */
export interface TradeListRow {
  /** Unique key: trade number and side of the row. */
  key: string;
  /** The trade it belongs to. */
  trade: BacktestTradeRow;
  /** Entry, exit, or the open end of a trade still open. */
  kind: 'entry' | 'exit' | 'open';
  /** TradingView's type text, e.g. `Entry long`. */
  type: string;
  /** Signal name. */
  signal: string;
  /** Bar start, or null for the open end. */
  timeMs: number | null;
  /** Price. */
  price: number;
}

/** Columns the Trades tab sorts by. */
export type TradeSortKey =
  | 'number'
  | 'time'
  | 'profit'
  | 'cum_profit'
  | 'runup'
  | 'drawdown'
  | 'qty'
  | 'duration';

/** Sort order of the Trades tab. */
export interface TradeSort {
  /** Column. */
  key: TradeSortKey;
  /** Descending when true. */
  desc: boolean;
}

/**
 * Returns the duration of a trade in bars (TradingView's Duration
 * column): from its entry bar to its exit bar, both included.
 * @param trade Trade.
 * @return Bars, or null without an exit bar.
 */
export function tradeDuration(trade: BacktestTradeRow): number | null {
  if (trade.exit_bar === null) return null;
  return trade.exit_bar - trade.entry_bar + 1;
}

/**
 * Returns the value a trade sorts by.
 * @param trade Trade.
 * @param key Column.
 * @return Number.
 */
function sortValue(trade: BacktestTradeRow, key: TradeSortKey): number {
  switch (key) {
    case 'time':
      return trade.entry_time_ms;
    case 'profit':
      return trade.profit;
    case 'cum_profit':
      return trade.cum_profit;
    case 'runup':
      return trade.runup;
    case 'drawdown':
      return trade.drawdown;
    case 'qty':
      return trade.qty;
    case 'duration':
      return tradeDuration(trade) ?? Number.NaN;
    default:
      return trade.number;
  }
}

/**
 * Returns the List of trades as table rows: each trade's exit row above
 * its entry row, as TradingView lists them, trades in the chosen order
 * (ties keep trade-number order).
 * @param trades Report trades.
 * @param sort Column and direction.
 * @return Two rows per trade.
 */
export function tradeListRows(
  trades: readonly BacktestTradeRow[],
  sort: TradeSort
): TradeListRow[] {
  const ordered = [...trades].sort((a, b) => {
    const diff = sortValue(a, sort.key) - sortValue(b, sort.key);
    const primary = sort.desc ? -diff : diff;
    return primary || a.number - b.number;
  });
  return ordered.flatMap(trade => {
    const side = trade.long ? 'long' : 'short';
    const end: TradeListRow = {
      key: `${trade.number}:exit`,
      trade,
      kind: trade.open ? 'open' : 'exit',
      type: `${trade.open ? 'Open' : 'Exit'} ${side}`,
      signal: trade.open ? 'Open' : (trade.exit_signal ?? ''),
      timeMs: trade.exit_time_ms,
      price: trade.exit_price,
    };
    const start: TradeListRow = {
      key: `${trade.number}:entry`,
      trade,
      kind: 'entry',
      type: `Entry ${side}`,
      signal: trade.entry_signal,
      timeMs: trade.entry_time_ms,
      price: trade.entry_price,
    };
    return [end, start];
  });
}

/** Columns of the Trades tab, in TradingView's order. */
export type TradeColumnId =
  | 'number'
  | 'type'
  | 'signal'
  | 'time'
  | 'price'
  | 'size'
  | 'return'
  | 'runup'
  | 'drawdown'
  | 'cumulative'
  | 'duration';

/** One column of the Trades tab. */
export interface TradeColumn {
  /** Stable id. */
  id: TradeColumnId;
  /** TradingView's header text. */
  label: string;
  /** Right-aligned numeric column. */
  numeric: boolean;
  /** Sorts when clicked, when the column has a sort key. */
  sort?: TradeSortKey;
}

/** The Trades tab's columns in TradingView's order. */
export const TRADE_COLUMNS: readonly TradeColumn[] = [
  {id: 'number', label: 'Trade #', numeric: false, sort: 'number'},
  {id: 'type', label: 'Type', numeric: false},
  {id: 'signal', label: 'Signal', numeric: false},
  {id: 'time', label: 'Date and time', numeric: false, sort: 'time'},
  {id: 'price', label: 'Price', numeric: true},
  {id: 'size', label: 'Size', numeric: true, sort: 'qty'},
  {id: 'return', label: 'Return %', numeric: true, sort: 'profit'},
  {id: 'runup', label: 'Favorable excursion', numeric: true, sort: 'runup'},
  {id: 'drawdown', label: 'Adverse excursion', numeric: true, sort: 'drawdown'},
  {
    id: 'cumulative',
    label: 'Cumulative P&L',
    numeric: true,
    sort: 'cum_profit',
  },
  {id: 'duration', label: 'Duration', numeric: true, sort: 'duration'},
];

/** The Trades tab's column setup: the ids of the hidden columns. */
export type ColumnSetup = ReadonlySet<TradeColumnId>;

/**
 * Returns the columns a setup shows, in TradingView's order.
 * @param setup Hidden column ids.
 * @return Visible columns.
 */
export function visibleColumns(setup: ColumnSetup): TradeColumn[] {
  return TRADE_COLUMNS.filter(column => !setup.has(column.id));
}

/**
 * Returns text as a CSV cell. Text that starts like a spreadsheet formula
 * (`=`, `+`, `-`, `@`, a tab or carriage return) gets a `'` first unless it
 * is a number, and cells with separators are quoted: signals come from
 * scripts, which may be someone else's. Mirrors `joseph_backtest::cell`.
 * @param text Cell text.
 * @return Safe CSV cell.
 */
export function csvCell(text: string): string {
  const formula = /^[=+\-@\t\r]/.test(text);
  const numeric = text.trim() !== '' && Number.isFinite(Number(text.trim()));
  const safe = formula && !numeric ? `'${text}` : text;
  return /[,"\n\r]/.test(safe) ? `"${safe.replace(/"/g, '""')}"` : safe;
}

/**
 * Writes a number in full precision, or an empty cell.
 * @param value Number.
 * @return Cell text.
 */
function csvNumber(value: number | null | undefined): string {
  return value === null || value === undefined || !Number.isFinite(value)
    ? ''
    : String(value);
}

/**
 * Writes a number rounded to two decimals, or an empty cell.
 * @param value Number.
 * @return Cell text.
 */
function csvMoney(value: number | null | undefined): string {
  return value === null || value === undefined || !Number.isFinite(value)
    ? ''
    : value.toFixed(2);
}

/** Header of the List of trades CSV (TradingView's columns). */
export const TRADES_CSV_HEADER =
  'Trade #,Type,Signal,Date/Time,Price,Contracts,Profit,Profit %,Cum. Profit,Cum. Profit %,Run-up,Run-up %,Drawdown,Drawdown %';

/**
 * Formats a CSV date as `YYYY-MM-DD HH:mm` in UTC.
 * @param ms UTC epoch milliseconds.
 * @return Date text.
 */
export function csvDate(ms: number): string {
  return new Date(ms).toISOString().slice(0, 16).replace('T', ' ');
}

/**
 * Formats a timestamp for the Properties rows and the XLSX export as
 * `YYYY-MM-DD HH:mm UTC`, or an em dash when there is none.
 * @param ms UTC epoch milliseconds.
 * @return Date text.
 */
export function dateTime(ms: number | null | undefined): string {
  return ms === null || ms === undefined ? '—' : `${csvDate(ms)} UTC`;
}

/**
 * Writes the List of trades as CSV, two rows per trade (entry, then exit,
 * or `Open` for a trade still open), as `joseph_backtest::trades_csv` does.
 * @param trades Report trades.
 * @return CSV text ending with a newline.
 */
export function tradesCsv(trades: readonly BacktestTradeRow[]): string {
  const lines = [TRADES_CSV_HEADER];
  for (const row of trades) {
    const side = row.long ? 'long' : 'short';
    const ends: Array<[string, string, number | null, number]> = [
      ['Entry', row.entry_signal, row.entry_time_ms, row.entry_price],
      [
        row.open ? 'Open' : 'Exit',
        row.exit_signal ?? '',
        row.exit_time_ms,
        row.exit_price,
      ],
    ];
    for (const [kind, signal, time, price] of ends) {
      lines.push(
        [
          String(row.number),
          `${kind} ${side}`,
          csvCell(signal),
          time === null ? '' : csvCell(csvDate(time)),
          csvNumber(price),
          csvNumber(row.qty),
          csvMoney(row.profit),
          csvMoney(row.profit_pct),
          csvMoney(row.cum_profit),
          csvMoney(row.cum_profit_pct),
          csvMoney(row.runup),
          csvMoney(row.runup_pct),
          csvMoney(row.drawdown),
          csvMoney(row.drawdown_pct),
        ].join(',')
      );
    }
  }
  return `${lines.join('\n')}\n`;
}

/**
 * Returns the metric sections of the Metrics tab and the exports, in
 * their display order.
 * @param report Report.
 * @return `[section, rows]` pairs.
 */
export function metricsSections(
  report: BacktestReport
): Array<[string, MetricRow[]]> {
  return [
    ['Returns', returnsRows(report)],
    ['Benchmarking', benchmarkingRows(report)],
    ['Risk-adjusted performance', riskAdjustedRows(report)],
    ['Trades analysis', tradesAnalysisRows(report)],
    ['Run-ups and drawdowns', excursionRows(report)],
    ['Capital efficiency', capitalEfficiencyRows(report)],
    ['Margin usage', marginRows(report)],
  ];
}

/**
 * Writes every metric of the Metrics tab's tables and the Trades
 * analysis as CSV: one row per metric with All, Long and Short values
 * and percentages, in the sections' order.
 * @param report Report.
 * @param currency Account currency code (written in its own column).
 * @return CSV text ending with a newline.
 */
export function metricsCsv(report: BacktestReport, currency: string): string {
  const lines = ['Tab,Metric,Unit,All,All %,Long,Long %,Short,Short %'];
  for (const [tab, rows] of metricsSections(report)) {
    for (const row of rows) {
      const unit =
        row.kind === 'money' ? currency : row.kind === 'percent' ? '%' : '';
      const cells = [0, 1, 2].flatMap(i => {
        const cell = row.cells[i];
        return [csvNumber(cell?.value), csvNumber(cell?.pct)];
      });
      lines.push(
        [csvCell(tab), csvCell(row.label), csvCell(unit), ...cells].join(',')
      );
    }
  }
  return `${lines.join('\n')}\n`;
}

/** The report context the Properties rows fall back to. */
export interface ReportContext {
  /** Symbol, when the report does not carry one. */
  symbol?: string | null;
  /** Timeframe, when the report does not carry one. */
  timeframe?: string | null;
}

/**
 * Returns the Properties tab's rows: date range, symbol info, inputs
 * and strategy properties as `[section, [term, value]]` pairs. Shared
 * by the Properties tab and the XLSX export.
 * @param report Report.
 * @param currency Account currency code.
 * @param context Symbol/timeframe fallbacks from the source.
 * @return Sections in display order.
 */
export function propertiesRows(
  report: BacktestReport,
  currency: string,
  context: ReportContext = {}
): Array<[string, Array<[string, string]>]> {
  const p = report.properties;
  const props = p.props;
  const size =
    props.qty_type === 'percent_of_equity'
      ? `${formatQty(props.qty_value)}% of equity`
      : props.qty_type === 'cash'
        ? formatMoney(props.qty_value, currency)
        : `${formatQty(props.qty_value)} contracts`;
  const commission =
    props.commission_type === 'percent'
      ? `${formatPlain(props.commission_value, 4)}%`
      : `${formatMoney(props.commission_value, currency)} per ${props.commission_type === 'cash_per_contract' ? 'contract' : 'order'}`;
  return [
    [
      'Date range',
      [
        [
          'Trading range',
          `${dateTime(p.first_trade_time_ms)} — ${dateTime(p.last_trade_time_ms)}`,
        ],
        [
          'Backtesting range',
          `${dateTime(p.first_bar_time_ms)} — ${dateTime(p.last_bar_time_ms)}`,
        ],
        ['Bars', formatPlain(p.bars, 0)],
      ],
    ],
    [
      'Symbol info',
      [
        ['Symbol', p.symbol ?? context.symbol ?? '—'],
        ['Timeframe', p.timeframe ?? context.timeframe ?? '—'],
        ['Tick size', String(props.mintick)],
      ],
    ],
    ['Strategy inputs', p.inputs.map(input => [input.name, input.value])],
    [
      'Strategy properties',
      [
        ['Initial capital', formatMoney(props.initial_capital, currency)],
        ['Base currency', props.currency ?? 'Default'],
        ['Order size', size],
        ['Pyramiding', `${props.pyramiding} orders`],
        ['Commission', commission],
        ['Slippage', `${props.slippage} ticks`],
        ['Margin for long positions', `${formatPlain(props.margin_long, 2)}%`],
        [
          'Margin for short positions',
          `${formatPlain(props.margin_short, 2)}%`,
        ],
        [
          'Recalculate',
          [
            props.calc_on_order_fills ? 'After order is filled' : '',
            props.calc_on_every_tick ? 'On every tick' : '',
          ]
            .filter(Boolean)
            .join(', ') || 'On bar close only',
        ],
        [
          'Fill orders',
          [
            props.use_bar_magnifier ? 'Bar magnifier' : '',
            props.process_orders_on_close ? 'On bar close' : '',
            'Standard OHLC',
          ]
            .filter(Boolean)
            .join(', '),
        ],
        ['Risk-free rate', `${formatPlain(props.risk_free_rate, 2)}%`],
      ],
    ],
  ];
}

/**
 * Returns the report as XLSX sheets — Metrics (every section, as the
 * metrics CSV's rows), Trades (every trade's two rows, as raw numbers)
 * and Properties — for TradingView's XLSX export.
 * @param report Report.
 * @param currency Account currency code.
 * @param context Symbol/timeframe fallbacks for the Properties rows.
 * @return Sheets in tab order.
 */
export function reportWorkbook(
  report: BacktestReport,
  currency: string,
  context: ReportContext = {}
): XlsxSheet[] {
  const metrics: Array<Array<XlsxCell | null>> = [
    [
      'Tab',
      'Metric',
      'Unit',
      'All',
      'All %',
      'Long',
      'Long %',
      'Short',
      'Short %',
    ],
  ];
  for (const [tab, rows] of metricsSections(report)) {
    for (const row of rows) {
      const unit =
        row.kind === 'money' ? currency : row.kind === 'percent' ? '%' : '';
      metrics.push([
        tab,
        row.label,
        unit,
        ...[0, 1, 2].flatMap(i => [
          row.cells[i]?.value ?? null,
          row.cells[i]?.pct ?? null,
        ]),
      ]);
    }
  }
  const trades: Array<Array<XlsxCell | null>> = [
    [
      'Trade #',
      'Type',
      'Signal',
      'Date/Time',
      'Price',
      'Contracts',
      'Profit',
      'Profit %',
      'Cum. Profit',
      'Cum. Profit %',
      'Run-up',
      'Run-up %',
      'Drawdown',
      'Drawdown %',
    ],
  ];
  for (const row of report.trades) {
    const side = row.long ? 'long' : 'short';
    const ends: Array<[string, string, number | null, number | null]> = [
      ['Entry', row.entry_signal, row.entry_time_ms, row.entry_price],
      [
        row.open ? 'Open' : 'Exit',
        row.exit_signal ?? '',
        row.exit_time_ms,
        row.exit_price,
      ],
    ];
    for (const [kind, signal, time, price] of ends) {
      trades.push([
        row.number,
        `${kind} ${side}`,
        signal,
        time === null ? '' : csvDate(time),
        price,
        row.qty,
        row.profit,
        row.profit_pct,
        row.cum_profit,
        row.cum_profit_pct,
        row.runup,
        row.runup_pct,
        row.drawdown,
        row.drawdown_pct,
      ]);
    }
  }
  const properties: Array<Array<XlsxCell | null>> = [
    ['Section', 'Property', 'Value'],
  ];
  for (const [section, rows] of propertiesRows(report, currency, context)) {
    for (const [term, value] of rows) {
      properties.push([section, term, value]);
    }
  }
  return [
    {name: 'Metrics', rows: metrics},
    {name: 'Trades', rows: trades},
    {name: 'Properties', rows: properties},
  ];
}

/**
 * Returns a file name for an export: the strategy and symbol, safe for
 * every file system.
 * @param parts Name parts.
 * @return Name without extension.
 */
export function exportName(...parts: string[]): string {
  return parts
    .join('-')
    .replace(/[^A-Za-z0-9._-]+/g, '_')
    .replace(/_+/g, '_')
    .slice(0, 120);
}
