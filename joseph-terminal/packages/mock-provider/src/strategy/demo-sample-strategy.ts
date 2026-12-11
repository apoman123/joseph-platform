/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The DEMO sample strategy: a textbook simple moving-average
 * cross that goes long when the fast average crosses above the slow one
 * and short when it crosses below. DEMO mode has no Pine engine, so the
 * sample runs here, through the DEMO broker, and returns the same result
 * shape as a Pine strategy run on the Market service (`pine.strategy`
 * holds the Strategy Report). It is generic sample content for trying the
 * Strategy Report, the Strategy Properties and the execution marks.
 */

import type {
  Candle,
  CatalogScript,
  PineResult,
  PlotPoint,
  ScriptResult,
  StrategyScript,
} from '@joseph/contracts';
import {
  demoProps,
  runDemoStrategy,
  type DemoOrder,
  type DemoStrategyBar,
} from './demo-strategy-report';
import {DEMO_INSTRUMENT_SPECS} from '../market/prices';

/** Script id of the DEMO sample strategy. */
export const DEMO_SAMPLE_STRATEGY_ID = 'builtin:sma-cross-sample';

/**
 * The sample's `strategy()` declaration: what the Strategy Properties
 * dialog shows before anything is changed.
 */
export const DEMO_SAMPLE_DECLARATION: Readonly<Record<string, unknown>> = {
  initial_capital: 10_000,
  default_qty_type: 'percent_of_equity',
  default_qty_value: 10,
  commission_type: 'percent',
  commission_value: 0.05,
  pyramiding: 0,
};

/** The sample's inputs in the catalog shape. */
const INPUTS: CatalogScript['inputs'] = {
  fast: {
    default: 9,
    title: 'Fast length',
    minimum: 1,
    maximum: 500,
    options: null,
    step: 1,
    group: '',
    tooltip: '',
  },
  slow: {
    default: 21,
    title: 'Slow length',
    minimum: 2,
    maximum: 1000,
    options: null,
    step: 1,
    group: '',
    tooltip: '',
  },
};

/** Description shared by the strategy and catalog entries. */
const DESCRIPTION =
  'DEMO sample: long when the fast simple moving average crosses above the slow one, short when it crosses below.';

/** The sample as the Strategy panel lists it. */
export const DEMO_SAMPLE_STRATEGY: StrategyScript = {
  script_id: DEMO_SAMPLE_STRATEGY_ID,
  origin: 'builtin',
  title: 'SMA Cross (sample)',
  description: DESCRIPTION,
  version: 0,
  inputs: INPUTS,
  source_available: false,
  enabled: true,
};

/** The sample as the DEMO script catalog lists it. */
export const DEMO_SAMPLE_CATALOG_SCRIPT: CatalogScript = {
  script_id: DEMO_SAMPLE_STRATEGY_ID,
  kind: 'strategy',
  origin: 'builtin',
  package: null,
  package_version: null,
  title: 'SMA Cross (sample)',
  short_title: 'SMA Cross',
  description: DESCRIPTION,
  category: 'Trend',
  overlay: true,
  inputs: INPUTS,
  requests: {},
  source_available: false,
  source_hash: 'demo',
  enabled: true,
  source: null,
  metrics: [],
};

/**
 * Returns the simple moving average of closes ending at each bar.
 * @param closes Closes.
 * @param length Bars averaged.
 * @return Averages, null until `length` bars exist.
 */
function sma(closes: readonly number[], length: number): Array<number | null> {
  let sum = 0;
  return closes.map((close, i) => {
    sum += close;
    if (i >= length) sum -= closes[i - length] ?? 0;
    return i + 1 >= length ? sum / length : null;
  });
}

/**
 * Reads a whole-number input within bounds.
 * @param value Input value.
 * @param fallback Default.
 * @param max Largest value.
 * @return Length.
 */
function length(value: unknown, fallback: number, max: number): number {
  return typeof value === 'number' && Number.isFinite(value)
    ? Math.min(max, Math.max(1, Math.round(value)))
    : fallback;
}

/** What a sample run needs. */
export interface DemoSampleRun {
  /** Instrument id. */
  instrumentId: string;
  /** Timeframe. */
  tf: string;
  /** Closed DEMO candles, oldest first. */
  candles: readonly Candle[];
  /** Input values (defaults fill the rest). */
  inputs: Readonly<Record<string, unknown>>;
  /** `strategy()` properties replacing the declaration, or null. */
  properties: Readonly<Record<string, unknown>> | null | undefined;
  /** Symbol tick size. */
  mintick: number;
}

/**
 * Returns a DEMO instrument's tick size.
 * @param instrumentId Instrument id.
 * @return Tick size; 0.01 for unknown instruments.
 */
export function demoMintick(instrumentId: string): number {
  const spec = DEMO_INSTRUMENT_SPECS.find(s => s.instrumentId === instrumentId);
  const tick = Number(spec?.tickSize ?? '0.01');
  return Number.isFinite(tick) && tick > 0 ? tick : 0.01;
}

/**
 * Runs the DEMO sample strategy.
 * @param run Candles, inputs and property overrides.
 * @return A DEMO result shaped like a Pine strategy run's.
 */
export function runDemoSample(run: DemoSampleRun): ScriptResult {
  const fast = length(run.inputs.fast, 9, 500);
  const slow = length(run.inputs.slow, 21, 1000);
  const bars: DemoStrategyBar[] = run.candles.map(candle => ({
    time_ms: candle.start_ms,
    open: Number(candle.open),
    high: Number(candle.high),
    low: Number(candle.low),
    close: Number(candle.close),
  }));
  const closes = bars.map(bar => bar.close);
  const fastLine = sma(closes, fast);
  const slowLine = sma(closes, slow);
  const decide = (i: number): DemoOrder[] => {
    const [a, b, c, d] = [
      fastLine[i - 1],
      slowLine[i - 1],
      fastLine[i],
      slowLine[i],
    ];
    if (a === null || b === null || c === null || d === null) return [];
    if (a === undefined || b === undefined || c === undefined) return [];
    if (d === undefined) return [];
    if (a <= b && c > d) return [{action: 'long', id: 'Long'}];
    if (a >= b && c < d) return [{action: 'short', id: 'Short'}];
    return [];
  };
  const props = demoProps(
    {...DEMO_SAMPLE_DECLARATION, ...(run.properties ?? {})},
    run.mintick
  );
  const output = runDemoStrategy(bars, props, decide, {
    symbol: run.instrumentId,
    timeframe: run.tf,
    inputs: [
      {name: 'Fast length', value: String(fast)},
      {name: 'Slow length', value: String(slow)},
    ],
  });
  const points = (line: Array<number | null>): PlotPoint[] =>
    bars.map((bar, i) => ({time_ms: bar.time_ms, value: line[i] ?? null}));
  const report = output.report;
  return {
    script_id: DEMO_SAMPLE_STRATEGY_ID,
    version: 0,
    kind: 'strategy',
    source_hash: 'demo',
    instrument_id: run.instrumentId,
    tf: run.tf,
    bars_count: bars.length,
    feed_state: 'DEMO',
    data_source: 'DEMO',
    complete: true,
    overlay: true,
    plots: [
      {name: 'Fast', points: points(fastLine)},
      {name: 'Slow', points: points(slowLine)},
    ],
    plot_styles: {
      Fast: {color: '#2962ff', width: 2},
      Slow: {color: '#ff9800', width: 2},
    },
    fills: [],
    orders: [],
    trades: [],
    position_size: report.equity.at(-1)?.position ?? 0,
    equity_curve: report.equity.map(point => ({
      time_ms: point.time_ms,
      value: point.equity,
    })),
    metrics: {
      initial_capital: report.initial_capital,
      net_profit: report.all.net_profit,
      net_profit_pct: report.all.net_profit_pct,
      total_trades: report.all.total_trades,
      max_drawdown_intrabar: report.max_drawdown_intrabar,
      max_drawdown_intrabar_pct: report.max_drawdown_intrabar_pct,
    },
    bar_closes: {},
    pine: {
      version: 6,
      format: 'price',
      // The report is plain JSON data (numbers, strings, arrays, objects).
      strategy: output as unknown as NonNullable<PineResult['strategy']>,
    },
  };
}
