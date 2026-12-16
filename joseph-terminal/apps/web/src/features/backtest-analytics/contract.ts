/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The frozen backtest analytics contract (Phase Q Q1): the
 * metrics JSON bundle the Rust engine, the API and this GUI all agree on —
 * meta, categories, per-metric value/format records and chart series. The
 * types mirror the contract; `parseAnalyticsBundle` is the runtime gate
 * every payload (mock fixture or real API) passes through before the panel
 * renders it.
 */

/** How a metric value is rendered in the panel. */
export type MetricFormat = 'pct' | 'ratio' | 'days' | 'currency' | 'count';

/** Run identity and shape, as the contract freezes it. */
export interface AnalyticsMeta {
  /** Instrument symbol the run traded. */
  symbol: string;
  /** Strategy that produced the run. */
  strategy_id: string;
  /** Number of bars in the run. */
  bars: number;
  /** Bar length in seconds. */
  bar_seconds: number;
  /** Periods per year used to annualize ratios. */
  periods_per_year: number;
  /** Benchmark symbol, or null when the run has none. */
  benchmark_symbol: string | null;
  /** First bar timestamp (ISO date or datetime). */
  start: string;
  /** Last bar timestamp (ISO date or datetime). */
  end: string;
  /** Account currency code for currency-formatted values. */
  currency: string;
}

/** One metric category; the ten contract keys are the panel's groups. */
export interface AnalyticsCategory {
  /** Stable category key, e.g. `risk_adjusted`. */
  key: string;
  /** Human label shown in the panel header. */
  label: string;
  /** Sort order (ascending). */
  order: number;
}

/** One metric: its value plus everything the panel needs to show it. */
export interface AnalyticsMetric {
  /** The value, or null when it is not computable (e.g. no benchmark). */
  value: number | null;
  /** How the value renders. */
  fmt: MetricFormat;
  /** Category key this metric belongs to. */
  category: string;
  /** Whether higher is better; null leaves the value uncolored. */
  higher_better: boolean | null;
  /** Human label shown in the panel row. */
  label: string;
  /** One-line explanation shown as the row tooltip. */
  description: string;
}

/** One series sample: `[timestamp ms, value]`. */
export type SeriesPoint = readonly [number, number];

/** Chart series of the bundle; pairs are oldest first. */
export interface AnalyticsSeries {
  /** Strategy equity curve. */
  equity: readonly SeriesPoint[];
  /** Benchmark equity curve, or null without a benchmark. */
  benchmark_equity: readonly SeriesPoint[] | null;
  /** Drawdown as a fraction of the running peak (≤ 0). */
  drawdown: readonly SeriesPoint[];
  /** Compounded return per month, keyed `YYYY-MM`. */
  monthly_returns: Readonly<Record<string, number>>;
  /** Rolling-window Sharpe over bars. */
  rolling_sharpe: readonly SeriesPoint[];
}

/** One complete analytics bundle, as the contract freezes it. */
export interface AnalyticsBundle {
  /** Contract schema version. */
  schema_version: number;
  /** Run identity and shape. */
  meta: AnalyticsMeta;
  /** Metric categories, in display order. */
  categories: readonly AnalyticsCategory[];
  /** Metrics keyed by contract metric key. */
  metrics: Readonly<Record<string, AnalyticsMetric>>;
  /** Chart series. */
  series: AnalyticsSeries;
}

/** The metric format strings the contract allows. */
const FORMATS: readonly string[] = [
  'pct',
  'ratio',
  'days',
  'currency',
  'count',
];

/**
 * Returns whether a value is a non-null object that is not an array.
 * @param value Unknown value.
 * @return True for plain objects.
 */
function isObject(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

/**
 * Returns whether a value is a finite number.
 * @param value Unknown value.
 * @return True for finite numbers.
 */
function isFiniteNumber(value: unknown): value is number {
  return typeof value === 'number' && Number.isFinite(value);
}

/**
 * Parses one series entry as a `[timestamp, value]` pair.
 * @param value Unknown value.
 * @return The pair, or null when it is not two finite numbers.
 */
function parsePoint(value: unknown): SeriesPoint | null {
  if (!Array.isArray(value) || value.length !== 2) return null;
  const [ts, v] = value as unknown[];
  if (!isFiniteNumber(ts) || !isFiniteNumber(v)) return null;
  return [ts, v];
}

/**
 * Parses one series as a list of `[timestamp, value]` pairs.
 * @param value Unknown value.
 * @return The points, or null when the value is not a pair array.
 */
function parsePoints(value: unknown): SeriesPoint[] | null {
  if (!Array.isArray(value)) return null;
  const points: SeriesPoint[] = [];
  for (const entry of value) {
    const point = parsePoint(entry);
    if (point === null) return null;
    points.push(point);
  }
  return points;
}

/**
 * Parses the meta block of a bundle.
 * @param value Unknown value.
 * @return The meta, or null when malformed.
 */
function parseMeta(value: unknown): AnalyticsMeta | null {
  if (!isObject(value)) return null;
  const {
    symbol,
    strategy_id,
    bars,
    bar_seconds,
    periods_per_year,
    benchmark_symbol,
    start,
    end,
    currency,
  } = value;
  if (
    typeof symbol !== 'string' ||
    typeof strategy_id !== 'string' ||
    !isFiniteNumber(bars) ||
    !isFiniteNumber(bar_seconds) ||
    !isFiniteNumber(periods_per_year) ||
    typeof start !== 'string' ||
    typeof end !== 'string' ||
    typeof currency !== 'string'
  ) {
    return null;
  }
  if (benchmark_symbol !== null && typeof benchmark_symbol !== 'string') {
    return null;
  }
  return {
    symbol,
    strategy_id,
    bars,
    bar_seconds,
    periods_per_year,
    benchmark_symbol,
    start,
    end,
    currency,
  };
}

/**
 * Parses the category list of a bundle.
 * @param value Unknown value.
 * @return The categories, or null when malformed.
 */
function parseCategories(value: unknown): AnalyticsCategory[] | null {
  if (!Array.isArray(value)) return null;
  const categories: AnalyticsCategory[] = [];
  for (const entry of value) {
    if (!isObject(entry)) return null;
    const {key, label, order} = entry;
    if (typeof key !== 'string' || typeof label !== 'string') return null;
    if (!isFiniteNumber(order)) return null;
    categories.push({key, label, order});
  }
  return categories;
}

/**
 * Parses the metric map of a bundle.
 * @param value Unknown value.
 * @return The metrics, or null when malformed.
 */
function parseMetrics(value: unknown): Record<string, AnalyticsMetric> | null {
  if (!isObject(value)) return null;
  const metrics: Record<string, AnalyticsMetric> = {};
  for (const [key, entry] of Object.entries(value)) {
    if (!isObject(entry)) return null;
    const {fmt, category, higher_better, label, description} = entry;
    if (typeof fmt !== 'string' || !FORMATS.includes(fmt)) return null;
    if (typeof category !== 'string') return null;
    if (typeof label !== 'string' || typeof description !== 'string') {
      return null;
    }
    if (higher_better !== null && typeof higher_better !== 'boolean') {
      return null;
    }
    const raw = entry.value;
    if (raw !== null && !isFiniteNumber(raw)) return null;
    metrics[key] = {
      value: raw === null ? null : raw,
      fmt: fmt as MetricFormat,
      category,
      higher_better,
      label,
      description,
    };
  }
  return metrics;
}

/**
 * Parses the series block of a bundle.
 * @param value Unknown value.
 * @return The series, or null when malformed.
 */
function parseSeries(value: unknown): AnalyticsSeries | null {
  if (!isObject(value)) return null;
  const equity = parsePoints(value.equity);
  const drawdown = parsePoints(value.drawdown);
  const rollingSharpe = parsePoints(value.rolling_sharpe);
  if (equity === null || drawdown === null || rollingSharpe === null) {
    return null;
  }
  let benchmarkEquity: SeriesPoint[] | null = null;
  if (value.benchmark_equity !== null && value.benchmark_equity !== undefined) {
    const parsed = parsePoints(value.benchmark_equity);
    if (parsed === null) return null;
    benchmarkEquity = parsed;
  }
  const monthlyRaw = value.monthly_returns;
  if (!isObject(monthlyRaw)) return null;
  const monthlyReturns: Record<string, number> = {};
  for (const [month, v] of Object.entries(monthlyRaw)) {
    if (!isFiniteNumber(v)) return null;
    monthlyReturns[month] = v;
  }
  return {
    equity,
    benchmark_equity: benchmarkEquity,
    drawdown,
    monthly_returns: monthlyReturns,
    rolling_sharpe: rollingSharpe,
  };
}

/**
 * Validates an unknown payload against the frozen contract.
 * @param input Any value, typically `JSON.parse` output from the API.
 * @return The normalized bundle, or null when the payload does not match
 *     the contract (wrong shape, unknown format, non-finite numbers).
 */
export function parseAnalyticsBundle(input: unknown): AnalyticsBundle | null {
  if (!isObject(input)) return null;
  const {schema_version, meta, categories, metrics, series} = input;
  if (!isFiniteNumber(schema_version) || schema_version < 1) return null;
  const parsedMeta = parseMeta(meta);
  const parsedCategories = parseCategories(categories);
  const parsedMetrics = parseMetrics(metrics);
  const parsedSeries = parseSeries(series);
  if (
    parsedMeta === null ||
    parsedCategories === null ||
    parsedMetrics === null ||
    parsedSeries === null
  ) {
    return null;
  }
  return {
    schema_version,
    meta: parsedMeta,
    categories: parsedCategories,
    metrics: parsedMetrics,
    series: parsedSeries,
  };
}
