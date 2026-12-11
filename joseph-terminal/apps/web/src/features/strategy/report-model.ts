/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The Strategy Report's view model: reading a run's report
 * (`StrategyReportOutput`), formatting its money, percentages and ratios,
 * the rows of the Performance, Trades analysis and Risk/performance tabs,
 * the List of trades with its sorting, and the CSV exports. Numbers here
 * are display values only; nothing feeds an order path.
 */

import {
  isStrategyReport,
  type BacktestReport,
  type BacktestSideStats,
  type BacktestTradeRow,
  type ScriptResult,
  type StrategyReportOutput,
} from '@joseph/contracts';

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
 * @return Text with a typographic minus.
 */
export function formatNumber(value: number, digits: number): string {
  const text = new Intl.NumberFormat('en-US', {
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
 * @return Text.
 */
export function formatQty(value: number): string {
  if (!Number.isFinite(value)) return '—';
  const text = new Intl.NumberFormat('en-US', {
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

/**
 * Returns the Performance tab: All, Long and Short columns.
 * @param report Report.
 * @return Rows.
 */
export function performanceRows(report: BacktestReport): MetricRow[] {
  return [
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
    allRow(
      'buy_hold',
      'Buy & hold return',
      'money',
      report.buy_hold_pnl,
      report.buy_hold_pct
    ),
    allRow(
      'max_runup',
      'Max equity run-up',
      'money',
      report.max_runup_intrabar,
      report.max_runup_intrabar_pct
    ),
    allRow(
      'max_drawdown',
      'Max equity drawdown',
      'money',
      report.max_drawdown_intrabar,
      report.max_drawdown_intrabar_pct
    ),
    sideRow(
      report,
      'max_contracts',
      'Max contracts held',
      'ratio',
      s => s.max_contracts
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
    sideRow(report, 'open_trades', 'Open trades', 'count', s => s.open_trades),
    allRow(
      'outperformance',
      'Strategy outperformance',
      'money',
      report.outperformance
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

/**
 * Returns the Risk/performance ratios tab.
 * @param report Report.
 * @return Rows.
 */
export function ratioRows(report: BacktestReport): MetricRow[] {
  return [
    allRow('sharpe', 'Sharpe ratio', 'ratio', report.sharpe),
    allRow('sortino', 'Sortino ratio', 'ratio', report.sortino),
    sideRow(
      report,
      'profit_factor',
      'Profit factor',
      'ratio',
      s => s.profit_factor
    ),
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
    allRow(
      'max_runup_close',
      'Max equity run-up (close-to-close)',
      'money',
      report.max_runup,
      report.max_runup_pct
    ),
    allRow(
      'max_runup_intrabar',
      'Max equity run-up (intrabar)',
      'money',
      report.max_runup_intrabar,
      report.max_runup_intrabar_pct
    ),
    allRow('avg_runup', 'Avg equity run-up', 'money', report.avg_runup),
    allRow(
      'avg_runup_bars',
      'Avg equity run-up duration (bars)',
      'bars',
      report.avg_runup_bars
    ),
    allRow(
      'max_drawdown_close',
      'Max equity drawdown (close-to-close)',
      'money',
      report.max_drawdown,
      report.max_drawdown_pct
    ),
    allRow(
      'max_drawdown_intrabar',
      'Max equity drawdown (intrabar)',
      'money',
      report.max_drawdown_intrabar,
      report.max_drawdown_intrabar_pct
    ),
    allRow('avg_drawdown', 'Avg equity drawdown', 'money', report.avg_drawdown),
    allRow(
      'avg_drawdown_bars',
      'Avg equity drawdown duration (bars)',
      'bars',
      report.avg_drawdown_bars
    ),
    allRow(
      'return_of_max_drawdown',
      'Return of max drawdown',
      'ratio',
      report.return_of_max_drawdown
    ),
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
      'margin_efficiency',
      'Margin efficiency',
      'percent',
      report.margin_efficiency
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

/** Columns the List of trades sorts by. */
export type TradeSortKey =
  'number' | 'time' | 'profit' | 'cum_profit' | 'runup' | 'drawdown' | 'qty';

/** Sort order of the List of trades. */
export interface TradeSort {
  /** Column. */
  key: TradeSortKey;
  /** Descending when true. */
  desc: boolean;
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
 * Writes every metric of the Performance, Trades analysis and
 * Risk/performance tabs as CSV: one row per metric with All, Long and
 * Short values and percentages.
 * @param report Report.
 * @param currency Account currency code (written in its own column).
 * @return CSV text ending with a newline.
 */
export function metricsCsv(report: BacktestReport, currency: string): string {
  const lines = ['Tab,Metric,Unit,All,All %,Long,Long %,Short,Short %'];
  const tabs: Array<[string, MetricRow[]]> = [
    ['Performance', performanceRows(report)],
    ['Trades analysis', tradesAnalysisRows(report)],
    ['Risk/performance ratios', ratioRows(report)],
  ];
  for (const [tab, rows] of tabs) {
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
