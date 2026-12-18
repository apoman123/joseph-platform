/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Pure transforms behind the Multi Report view: the
 * bundle's nullable metrics as display text, the pooled-equity pairs as a
 * chart series, the correlation matrix as a capped grid and the per-symbol
 * rows as a sorted list. Every non-finite metric arrives as JSON null and
 * renders as an em dash.
 */

import {formatFixed} from '@joseph/chart-trading';
import type {
  MultiCorrelation,
  MultiPerSymbolRow,
  MultiPooledEquity,
} from '@joseph/contracts';
import type {SeriesPoint} from '../backtest-analytics/contract';

/** Text for a metric the bundle carries as null. */
export const MISSING_TEXT = '—';

/** Largest instrument count the correlation grid renders. */
export const MAX_CORRELATION_LABELS = 100;

/**
 * Formats one nullable metric as fixed-point text.
 * @param value The metric, null when the bundle could not compute it.
 * @param digits Fraction digits.
 * @return Grouped fixed-point text, or the em dash for null.
 */
export function fixed(value: number | null, digits: number): string {
  if (value === null || !Number.isFinite(value)) return MISSING_TEXT;
  return formatFixed(String(value), digits);
}

/**
 * Formats one 0–1 fraction as a percentage.
 * @param value The fraction, null when the bundle could not compute it.
 * @param digits Percentage fraction digits.
 * @return Text like `75.0%`, or the em dash for null.
 */
export function fraction(value: number | null, digits = 1): string {
  if (value === null || !Number.isFinite(value)) return MISSING_TEXT;
  return `${formatFixed(String(value * 100), digits)}%`;
}

/**
 * Formats one metric the bundle already carries as a percent (the pooled
 * drawdown episodes are ×100 in the contract).
 * @param value The percent value, null when the bundle could not compute it.
 * @param digits Fraction digits.
 * @return Text like `-0.50%`, or the em dash for null.
 */
export function percent(value: number | null, digits = 2): string {
  if (value === null || !Number.isFinite(value)) return MISSING_TEXT;
  return `${formatFixed(String(value), digits)}%`;
}

/**
 * Converts the bundle's pooled-equity pairs to chart points.
 * @param pooled The bundle's pooled-equity section.
 * @return Finite `[time_ms, equity]` points in bundle order.
 */
export function pooledEquitySeries(
  pooled: MultiPooledEquity
): SeriesPoint[] {
  const series: SeriesPoint[] = [];
  for (const point of pooled.points) {
    const [time, equity] = point;
    if (
      typeof time === 'number' &&
      Number.isFinite(time) &&
      typeof equity === 'number' &&
      Number.isFinite(equity)
    ) {
      series.push([time, equity]);
    }
  }
  return series;
}

/**
 * Returns the inline background of one correlation cell on the diverging
 * ±1 scale: the loss token for a negative correlation, the profit token
 * otherwise, mixed by the cell's share of the full scale.
 * @param value The correlation, null where undefined.
 * @return CSS background, or undefined for a missing cell.
 */
export function correlationColor(
  value: number | null
): string | undefined {
  if (value === null || !Number.isFinite(value)) return undefined;
  const share = Math.max(10, Math.round(Math.abs(value) * 100));
  const token = value >= 0 ? 'var(--bid)' : 'var(--ask)';
  return `color-mix(in srgb, ${token} ${share}%, transparent)`;
}

/** One capped correlation grid. */
export interface CorrelationGrid {
  /** Whether labels were dropped to fit the grid cap. */
  capped: boolean;
  /** Cell values for the rendered labels, null where undefined. */
  matrix: Array<Array<number | null>>;
  /** Row and column labels actually rendered. */
  labels: string[];
  /** Total label count before the cap. */
  total: number;
}

/**
 * Caps the correlation matrix to the DOM-grid budget.
 * @param correlation The bundle's correlation section.
 * @return The rendered labels, matrix and cap information.
 */
export function correlationGrid(
  correlation: MultiCorrelation
): CorrelationGrid {
  const total = correlation.labels.length;
  const kept = Math.min(total, MAX_CORRELATION_LABELS);
  const labels = correlation.labels.slice(0, kept);
  const matrix: Array<Array<number | null>> = [];
  for (let row = 0; row < kept; row += 1) {
    const source = correlation.matrix[row] ?? [];
    const cells: Array<number | null> = [];
    for (let column = 0; column < kept; column += 1) {
      const value = source[column];
      cells.push(
        typeof value === 'number' && Number.isFinite(value) ? value : null
      );
    }
    matrix.push(cells);
  }
  return {labels, matrix, capped: total > kept, total};
}

/**
 * Returns the human label of one leaderboard metric.
 * @param metric The contract metric name.
 * @return The display label; unknown metrics pass through.
 */
export function metricLabel(metric: string): string {
  const labels: Record<string, string> = {
    net_pnl: 'Net P&L',
    profit_factor: 'Profit factor',
    sharpe: 'Sharpe',
    max_drawdown: 'Max drawdown',
  };
  return labels[metric] ?? metric;
}

/**
 * Formats one leaderboard value with the units of its metric: the
 * drawdown metric is a fraction, the rest are raw floats.
 * @param metric The contract metric name.
 * @param value The ranked value, null when not finite.
 * @return Display text for the value.
 */
export function metricValue(metric: string, value: number | null): string {
  return metric === 'max_drawdown' ? fraction(value) : fixed(value, 2);
}

/**
 * Returns one P&L bar's width as a percentage of the largest magnitude.
 * @param value The bucket's P&L, null when undefined.
 * @param maxAbs The largest absolute P&L across the bars.
 * @return Width percentage, at least 2% for a present value, 0 for null.
 */
export function barWidth(value: number | null, maxAbs: number): number {
  if (value === null || !Number.isFinite(value) || maxAbs <= 0) return 0;
  return Math.max(2, Math.round((Math.abs(value) / maxAbs) * 100));
}

/**
 * Returns the colour class of one P&L value.
 * @param value The P&L, null when undefined.
 * @return `j-pos`, `j-neg` or an empty string.
 */
export function pnlTone(value: number | null): string {
  if (value === null || !Number.isFinite(value) || value === 0) return '';
  return value > 0 ? 'j-pos' : 'j-neg';
}

/** Numeric columns of the per-symbol table that sort. */
export type PerSymbolSortKey =
  | 'net_pnl'
  | 'trades'
  | 'win_rate'
  | 'profit_factor'
  | 'max_drawdown'
  | 'sharpe';

/** One sort direction. */
export type SortDirection = 'asc' | 'desc';

/**
 * Sorts per-symbol rows by one numeric column.
 * @param rows The bundle's per-symbol rows, in request order.
 * @param key The column to sort by.
 * @param direction Sort direction.
 * @return A new sorted array; null metrics sort last in both directions.
 */
export function sortPerSymbol(
  rows: readonly MultiPerSymbolRow[],
  key: PerSymbolSortKey,
  direction: SortDirection
): MultiPerSymbolRow[] {
  const sign = direction === 'asc' ? 1 : -1;
  return [...rows].sort((left, right) => {
    const a = left[key];
    const b = right[key];
    const aMissing = a === null || !Number.isFinite(a);
    const bMissing = b === null || !Number.isFinite(b);
    if (aMissing && bMissing) return 0;
    if (aMissing) return 1;
    if (bMissing) return -1;
    return (a - b) * sign;
  });
}