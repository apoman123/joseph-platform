/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Tests for the Strategy Report view model: formatting, the
 * Metrics tab's section builders, the trades analysis, the Trades tab's
 * columns, the CSV exports (the trades CSV is checked against the
 * engine's own `trades_csv` test case) and the XLSX workbook.
 */

import type {BacktestTradeRow, ScriptResult} from '@joseph/contracts';
import {
  demoProps,
  runDemoStrategy,
  type DemoOrder,
} from '@joseph/mock-provider';
import {describe, expect, it} from 'vitest';
import {
  SIDE_LABELS,
  TRADES_CSV_HEADER,
  TRADE_COLUMNS,
  benchmarkingRows,
  bestTimeBucket,
  capitalEfficiencyRows,
  csvCell,
  excursionRows,
  exportName,
  formatCell,
  formatMoney,
  formatNumber,
  formatPercent,
  formatQty,
  marginRows,
  metricsCsv,
  outcomeCounts,
  periodRows,
  profitHistogram,
  profitStructure,
  propertiesRows,
  reportWorkbook,
  returnsRows,
  riskAdjustedRows,
  sideColumns,
  streakSummary,
  strategyReportOf,
  timeBuckets,
  timeBucketLabel,
  tradeDuration,
  tradeListRows,
  tradesAnalysisRows,
  tradesCsv,
  visibleColumns,
  overviewRows,
} from './report-model';

const DAY = 86_400_000;

/**
 * Runs a long, a short reversal and a close over five daily bars.
 * @return Report output.
 */
function sample() {
  const bars = [
    [100, 100],
    [100, 104],
    [110, 110],
    [110, 106],
    [106, 106],
  ].map(([open = 0, close = 0], day) => ({
    time_ms: day * DAY,
    open,
    high: Math.max(open, close) + 1,
    low: Math.min(open, close) - 1,
    close,
  }));
  const orders: Record<number, DemoOrder[]> = {
    0: [{action: 'long', id: 'L'}],
    1: [{action: 'short', id: 'S', comment: 'Flip'}],
    3: [{action: 'close', id: 'X'}],
  };
  return runDemoStrategy(
    bars,
    demoProps({initial_capital: 1000}, 0.01),
    i => orders[i] ?? [],
    {symbol: 'TEST', timeframe: '1d', inputs: [{name: 'Length', value: '3'}]}
  );
}

/** The engine's `trades_csv` test row (crates/backtest/src/csv.rs). */
const ROW: BacktestTradeRow = {
  number: 1,
  long: true,
  qty: 2,
  entry_id: 'L',
  entry_signal: 'Long',
  entry_bar: 1,
  entry_time_ms: 0,
  entry_price: 100,
  exit_id: 'X',
  exit_signal: '=bad',
  exit_bar: 2,
  exit_time_ms: 86_400_000,
  exit_price: 110.5,
  profit: 21,
  profit_pct: 10.5,
  cum_profit: 21,
  cum_profit_pct: 0.0021,
  runup: 22,
  runup_pct: 11,
  drawdown: -1,
  drawdown_pct: -0.5,
  open: false,
};

describe('formatting', () => {
  it('formats money, percentages and quantities', () => {
    expect(formatNumber(1234.567, 2)).toBe('1,234.57');
    expect(formatNumber(-0.001, 2)).toBe('0.00');
    expect(formatNumber(-5, 1)).toBe('−5.0');
    expect(formatMoney(-1234.5, 'USD')).toBe('−1,234.50 USD');
    expect(formatMoney(12, '')).toBe('12.00');
    expect(formatMoney(null, 'USD')).toBe('—');
    expect(formatPercent(12.345)).toBe('12.35%');
    expect(formatPercent(Number.NaN)).toBe('—');
    expect(formatQty(0.12500001)).toBe('0.12500001');
    expect(formatQty(-3)).toBe('−3');
  });

  it('shows money metrics in currency, percent or both', () => {
    const cell = {value: 50, pct: 5};
    const both = {currency: true, percent: true};
    expect(formatCell(cell, 'money', both, 'USD')).toEqual([
      '50.00 USD',
      '5.00%',
    ]);
    expect(
      formatCell(cell, 'money', {currency: false, percent: true}, 'USD')
    ).toEqual(['5.00%']);
    expect(
      formatCell(cell, 'money', {currency: true, percent: false}, 'USD')
    ).toEqual(['50.00 USD']);
    // Money without a percentage keeps its amount whatever the toggle.
    expect(
      formatCell({value: 3}, 'money', {currency: false, percent: true}, '')
    ).toEqual(['3.00']);
    expect(formatCell({value: 1.23456}, 'ratio', both, '')).toEqual(['1.235']);
    expect(formatCell({value: 7.6}, 'bars', both, '')).toEqual(['8']);
    expect(formatCell({value: null}, 'percent', both, '')).toEqual(['—']);
  });
});

describe('metric tables', () => {
  const {report} = sample();

  it('builds the headline and the All, Long and Short columns', () => {
    const overview = overviewRows(report);
    expect(overview.map(row => row.id)).toEqual([
      'net_profit',
      'max_drawdown',
      'total_trades',
      'percent_profitable',
      'profit_factor',
    ]);
    expect(overview[0]?.cells[0]?.value).toBe(14);
    expect(overview[0]?.cells[0]?.pct).toBeCloseTo(1.4);
    const net = returnsRows(report).find(row => row.id === 'net_profit');
    expect(net?.cells.map(cell => cell.value)).toEqual([14, 10, 4]);
    expect(sideColumns('all')).toEqual([0, 1, 2]);
    expect(sideColumns('long')).toEqual([1]);
    expect(sideColumns('short')).toEqual([2]);
    expect(SIDE_LABELS).toEqual(['All', 'Long', 'Short']);
  });

  it('builds every Metrics tab section', () => {
    const benchmark = benchmarkingRows(report);
    expect(benchmark.map(row => row.id)).toEqual(
      expect.arrayContaining([
        'net_profit',
        'buy_hold',
        'outperformance',
        'buy_hold_max_drawdown',
      ])
    );
    const buyHold = benchmark.find(row => row.id === 'buy_hold');
    expect(buyHold?.cells).toHaveLength(1);
    const winners = tradesAnalysisRows(report).find(
      row => row.id === 'winners'
    );
    expect(winners?.cells.map(cell => cell.value)).toEqual([2, 1, 1]);
    expect(riskAdjustedRows(report).map(row => row.id)).toEqual(
      expect.arrayContaining(['sharpe', 'sortino', 'risk_free_rate', 'cagr'])
    );
    expect(excursionRows(report).map(row => row.id)).toEqual(
      expect.arrayContaining([
        'max_runup_intrabar',
        'max_drawdown_intrabar',
        'current_drawdown',
        'drawdown_periods',
      ])
    );
    expect(capitalEfficiencyRows(report).map(row => row.id)).toEqual(
      expect.arrayContaining(['margin_calls', 'liquidated_volume', 'cagr'])
    );
    expect(marginRows(report).map(row => row.id)).toEqual(
      expect.arrayContaining(['avg_margin_used', 'max_margin_used'])
    );
    expect(returnsRows(report).map(row => row.id)).toEqual(
      expect.arrayContaining([
        'initial_capital',
        'expected_payoff',
        'percent_profitable',
      ])
    );
  });

  it('reads only valid reports', () => {
    const output = sample();
    const result = {pine: {version: 6, format: 'price', strategy: output}};
    expect(strategyReportOf(result as unknown as ScriptResult)).toBe(output);
    const sdk = {strategy: output};
    expect(strategyReportOf(sdk as unknown as ScriptResult)).toBe(output);
    const both = {strategy: output, pine: {strategy: {fills: []}}};
    expect(strategyReportOf(both as unknown as ScriptResult)).toBe(output);
    const broken = {pine: {version: 6, format: 'price', strategy: {fills: []}}};
    expect(strategyReportOf(broken as unknown as ScriptResult)).toBeNull();
    expect(strategyReportOf(null)).toBeNull();
  });
});

describe('List of trades', () => {
  const {report} = sample();

  it('lists each exit above its entry, newest trade first by default', () => {
    const rows = tradeListRows(report.trades, {key: 'number', desc: true});
    expect(rows.map(row => [row.trade.number, row.type, row.signal])).toEqual([
      [2, 'Exit short', 'X'],
      [2, 'Entry short', 'Flip'],
      [1, 'Exit long', 'Flip'],
      [1, 'Entry long', 'L'],
    ]);
    expect(rows[0]?.timeMs).toBe(4 * DAY);
  });

  it('sorts by profit and marks open trades', () => {
    const open = {
      ...ROW,
      number: 2,
      open: true,
      exit_time_ms: null,
      profit: 50,
    };
    const rows = tradeListRows([ROW, open], {key: 'profit', desc: false});
    expect(rows.map(row => row.key)).toEqual([
      '1:exit',
      '1:entry',
      '2:exit',
      '2:entry',
    ]);
    expect(rows[2]).toMatchObject({
      kind: 'open',
      type: 'Open long',
      timeMs: null,
    });
  });
});

describe('trades analysis', () => {
  const {report} = sample();

  it('structures the profit into TradingView bars', () => {
    const bars = profitStructure(report);
    expect(bars.map(bar => bar.label)).toEqual([
      'Gross profit',
      'Gross loss',
      'Commissions',
      'Open P&L',
      'Net profit',
    ]);
    expect(bars.at(-1)?.value).toBe(14);
    expect(bars.at(-1)?.pct).toBeCloseTo(1.4);
  });

  it('buckets the profits and marks the wins', () => {
    const histogram = profitHistogram(report.trades);
    expect(histogram.buckets.reduce((sum, b) => sum + b.count, 0)).toBe(
      report.trades.length
    );
    expect(histogram.avgWin).toBeCloseTo(7);
    expect(histogram.largestWin).toBeCloseTo(10);
    expect(histogram.avgLoss).toBeNull();
    expect(histogram.largestLoss).toBeNull();
    expect(profitHistogram([]).buckets).toEqual([]);
  });

  it('counts outcomes and streaks', () => {
    expect(outcomeCounts(report.all)).toMatchObject({
      winners: 2,
      losers: 0,
      total: 2,
    });
    const streaks = streakSummary(report);
    expect(streaks.winCount).toBe(2);
    expect(streaks.lossCount).toBe(0);
    expect(streaks.current).toBe(2);
  });

  it('labels and picks the best time bucket', () => {
    expect(timeBucketLabel('hour', 8)).toBe('08:00');
    expect(timeBucketLabel('weekday', 0)).toBe('Sunday');
    expect(timeBucketLabel('month', 3)).toBe('March');
    const hours = timeBuckets(report, 'hour');
    expect(hours.reduce((sum, bucket) => sum + bucket.trades, 0)).toBe(
      report.trades.length
    );
    expect(bestTimeBucket(hours)?.net_profit).toBeCloseTo(14);
    expect(bestTimeBucket([])).toBeNull();
  });

  it('maps the equity periods onto rows', () => {
    const rows = periodRows(report);
    expect(rows).toHaveLength(report.periods.length);
    rows.forEach((row, i) => {
      const period = report.periods[i];
      expect(row).toBeDefined();
      expect(row?.up).toBe(period?.up);
      expect(row?.bars).toBe(period?.bars);
      expect(row?.amount).toBe(period?.amount);
    });
  });
});

describe('Trades tab', () => {
  it('lists TradingView columns and hides the ones set up away', () => {
    expect(TRADE_COLUMNS.map(column => column.id)).toEqual([
      'number',
      'type',
      'signal',
      'time',
      'price',
      'size',
      'return',
      'runup',
      'drawdown',
      'cumulative',
      'duration',
    ]);
    expect(visibleColumns(new Set())).toHaveLength(TRADE_COLUMNS.length);
    expect(
      visibleColumns(new Set(['duration', 'signal'])).map(column => column.id)
    ).not.toContain('duration');
    expect(
      visibleColumns(new Set(['duration', 'signal'])).map(column => column.id)
    ).toEqual(
      TRADE_COLUMNS.filter(c => c.id !== 'duration' && c.id !== 'signal').map(
        c => c.id
      )
    );
  });

  it('measures a trade duration in bars', () => {
    expect(tradeDuration(ROW)).toBe(2);
    const open = {...ROW, exit_bar: null};
    expect(tradeDuration(open)).toBeNull();
  });
});

describe('CSV', () => {
  it('writes the engine trades_csv columns and rows', () => {
    const open = {
      ...ROW,
      number: 2,
      long: false,
      exit_id: null,
      exit_signal: null,
      exit_bar: null,
      exit_time_ms: null,
      open: true,
    };
    const lines = tradesCsv([ROW, open]).trimEnd().split('\n');
    expect(lines[0]).toBe(TRADES_CSV_HEADER);
    expect(lines[1]).toBe(
      '1,Entry long,Long,1970-01-01 00:00,100,2,21.00,10.50,21.00,0.00,22.00,11.00,-1.00,-0.50'
    );
    expect(lines[2]).toBe(
      "1,Exit long,'=bad,1970-01-02 00:00,110.5,2,21.00,10.50,21.00,0.00,22.00,11.00,-1.00,-0.50"
    );
    expect(lines[4]?.startsWith('2,Open short,,,110.5,2,')).toBe(true);
    expect(lines).toHaveLength(5);
  });

  it('neutralises formulas and quotes separators like the engine', () => {
    expect(csvCell('Long')).toBe('Long');
    expect(csvCell('=HYPERLINK(1)')).toBe("'=HYPERLINK(1)");
    expect(csvCell('-5')).toBe('-5');
    expect(csvCell('@x')).toBe("'@x");
    expect(csvCell('a,b')).toBe('"a,b"');
    expect(csvCell('say "hi"')).toBe('"say ""hi"""');
  });

  it('writes every metric with its unit', () => {
    const csv = metricsCsv(sample().report, 'USD').split('\n');
    expect(csv[0]).toBe('Tab,Metric,Unit,All,All %,Long,Long %,Short,Short %');
    expect(
      csv.some(line => line.startsWith('Returns,Net profit,USD,14,1.4'))
    ).toBe(true);
    expect(
      csv.some(line => line.startsWith('Benchmarking,Buy & hold return'))
    ).toBe(true);
    expect(
      csv.some(line => line.startsWith('Risk-adjusted performance,Sharpe'))
    ).toBe(true);
    expect(
      csv.some(line => line.startsWith('Capital efficiency,Margin calls'))
    ).toBe(true);
    expect(
      csv.some(line =>
        line.startsWith('Run-ups and drawdowns,Max equity drawdown (intrabar)')
      )
    ).toBe(true);
  });

  it('builds safe file names', () => {
    expect(exportName('SMA Cross (sample)', 'mock:perp:BTCUSD', 'trades')).toBe(
      'SMA_Cross_sample_-mock_perp_BTCUSD-trades'
    );
  });
});

describe('XLSX export', () => {
  it('builds the Metrics, Trades and Properties sheets', () => {
    const {report} = sample();
    const sheets = reportWorkbook(report, 'USD');
    expect(sheets.map(sheet => sheet.name)).toEqual([
      'Metrics',
      'Trades',
      'Properties',
    ]);
    const metrics = sheets[0]?.rows ?? [];
    expect(metrics[0]).toEqual([
      'Tab',
      'Metric',
      'Unit',
      'All',
      'All %',
      'Long',
      'Long %',
      'Short',
      'Short %',
    ]);
    const net = metrics.find(
      row => row[0] === 'Returns' && row[1] === 'Net profit'
    );
    expect(net?.[2]).toBe('USD');
    expect(net?.[3]).toBe(14);
    expect(Number(net?.[4])).toBeCloseTo(1.4);
    // The trades keep the engine's two-rows-per-trade shape, as numbers.
    const trades = sheets[1]?.rows ?? [];
    expect(trades[1]?.slice(0, 5)).toEqual([
      1,
      'Entry long',
      'L',
      '1970-01-02 00:00',
      100,
    ]);
    const properties = sheets[2]?.rows ?? [];
    const capital = properties.find(row => row[1] === 'Initial capital');
    expect(capital?.[0]).toBe('Strategy properties');
    expect(capital?.[2]).toBe('1,000.00 USD');
    // The Properties sheet mirrors the shared rows, plus its header.
    const rows = propertiesRows(report, 'USD');
    expect(properties).toHaveLength(
      1 + rows.reduce((sum, [, terms]) => sum + terms.length, 0)
    );
  });
});
