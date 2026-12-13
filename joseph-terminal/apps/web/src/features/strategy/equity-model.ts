/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Transforms behind the Strategy Report's equity chart:
 * equity, buy and hold and drawdown in money or percent of initial
 * capital, the linear or log value scale, drag zoom with the zoomed
 * range's statistics, and mapping a pointer to the bar it is over.
 */

import type {BacktestReport, BacktestTradeRow} from '@joseph/contracts';

/** Money or percent of initial capital. */
export type EquityUnit = 'absolute' | 'percent';

/** The series of the equity chart, one value per bar. */
export interface EquitySeries {
  /** Bar starts, UTC epoch ms. */
  times: number[];
  /** Equity, or its change in percent of initial capital. */
  equity: number[];
  /** Buy and hold, in the same unit. */
  buyHold: number[];
  /** Drawdown from the running peak, zero or below (money or percent). */
  drawdown: number[];
}

/**
 * Returns the chart series of a report.
 * @param report Report.
 * @param unit Money or percent of initial capital.
 * @return Series; empty when the report has no bars.
 */
export function equitySeries(
  report: BacktestReport,
  unit: EquityUnit
): EquitySeries {
  const capital = report.initial_capital;
  const change = (value: number) => (capital ? (value / capital - 1) * 100 : 0);
  return {
    times: report.equity.map(point => point.time_ms),
    equity: report.equity.map(point =>
      unit === 'percent' ? change(point.equity) : point.equity
    ),
    buyHold: report.equity.map(point =>
      unit === 'percent' ? change(point.buy_hold_equity) : point.buy_hold_equity
    ),
    drawdown: report.equity.map(point =>
      unit === 'percent' ? -point.drawdown_pct : -point.drawdown
    ),
  };
}

/** A value axis. */
export interface ValueScale {
  /** Smallest value shown. */
  min: number;
  /** Largest value shown. */
  max: number;
  /** Logarithmic when true. */
  log: boolean;
  /** Unit of the values (log percent works on 1 + v / 100). */
  unit: EquityUnit;
}

/**
 * Returns the number a log scale works on: the value itself for money,
 * the growth factor for percent.
 * @param value Value.
 * @param unit Unit.
 * @return Positive number, or NaN when the log of it is undefined.
 */
function logBase(value: number, unit: EquityUnit): number {
  const base = unit === 'percent' ? 1 + value / 100 : value;
  return base > 0 ? Math.log(base) : Number.NaN;
}

/**
 * Returns whether every value can be drawn on a log scale.
 * @param values Values.
 * @param unit Unit.
 * @return True when all are above zero (growth above -100% in percent).
 */
export function logAllowed(
  values: readonly number[],
  unit: EquityUnit
): boolean {
  return values.every(value => Number.isFinite(logBase(value, unit)));
}

/**
 * Returns the scale that fits `values`, padded by 5%.
 * @param values Values (non-finite ones are ignored).
 * @param log Logarithmic scale requested.
 * @param unit Unit.
 * @return Scale; flat data gets a unit band.
 */
export function fitScale(
  values: readonly number[],
  log: boolean,
  unit: EquityUnit
): ValueScale {
  const finite = values.filter(Number.isFinite);
  const useLog = log && finite.length > 0 && logAllowed(finite, unit);
  if (!finite.length) return {min: 0, max: 1, log: false, unit};
  let min = Math.min(...finite);
  let max = Math.max(...finite);
  if (min === max) {
    const pad = Math.abs(min) * 0.01 || 1;
    min -= pad;
    max += pad;
  }
  if (!useLog) {
    const pad = (max - min) * 0.05;
    return {min: min - pad, max: max + pad, log: false, unit};
  }
  return {min, max, log: true, unit};
}

/**
 * Maps a value to a vertical position.
 * @param value Value.
 * @param scale Scale.
 * @param height Drawing height; 0 is the top.
 * @return Y coordinate.
 */
export function valueToY(
  value: number,
  scale: ValueScale,
  height: number
): number {
  if (scale.log) {
    const lo = logBase(scale.min, scale.unit);
    const hi = logBase(scale.max, scale.unit);
    const v = logBase(value, scale.unit);
    const span = hi - lo || 1;
    return height - ((v - lo) / span) * height;
  }
  const span = scale.max - scale.min || 1;
  return height - ((value - scale.min) / span) * height;
}

/**
 * Returns evenly spaced axis ticks of a scale.
 * @param scale Scale.
 * @param count Ticks wanted.
 * @return Values from bottom to top.
 */
export function scaleTicks(scale: ValueScale, count = 4): number[] {
  const out: number[] = [];
  for (let i = 0; i <= count; i += 1) {
    const t = i / count;
    if (scale.log) {
      const lo = logBase(scale.min, scale.unit);
      const hi = logBase(scale.max, scale.unit);
      const base = Math.exp(lo + (hi - lo) * t);
      out.push(scale.unit === 'percent' ? (base - 1) * 100 : base);
    } else {
      out.push(scale.min + (scale.max - scale.min) * t);
    }
  }
  return out;
}

/** An index range of bars, both ends included. */
export interface IndexRange {
  /** First bar. */
  start: number;
  /** Last bar. */
  end: number;
}

/**
 * Returns a zoom range from two indexes in either order, clamped to the
 * data and at least two bars wide.
 * @param a One end.
 * @param b Other end.
 * @param count Bars in the data.
 * @return Range, or null when the data has fewer than two bars.
 */
export function zoomRange(
  a: number,
  b: number,
  count: number
): IndexRange | null {
  if (count < 2) return null;
  let start = Math.max(0, Math.min(count - 1, Math.round(Math.min(a, b))));
  let end = Math.max(0, Math.min(count - 1, Math.round(Math.max(a, b))));
  if (end - start < 1) {
    if (end < count - 1) end += 1;
    else start -= 1;
  }
  return {start, end};
}

/**
 * Zooms a range in or out around an anchor bar, as the mouse wheel does.
 * @param range Current range.
 * @param anchor Bar under the pointer.
 * @param factor Below 1 zooms in, above 1 out.
 * @param count Bars in the data.
 * @return New range, or null when it covers everything.
 */
export function wheelZoom(
  range: IndexRange,
  anchor: number,
  factor: number,
  count: number
): IndexRange | null {
  const width = Math.max(2, (range.end - range.start) * factor);
  const share = (anchor - range.start) / Math.max(1, range.end - range.start);
  const start = anchor - width * share;
  const zoomed = zoomRange(start, start + width, count);
  if (!zoomed || (zoomed.start === 0 && zoomed.end === count - 1)) {
    return null;
  }
  return zoomed;
}

/**
 * Returns the bar index under a horizontal position.
 * @param x Position from the left edge.
 * @param width Drawing width.
 * @param range Bars shown.
 * @return Nearest bar index.
 */
export function indexAtX(x: number, width: number, range: IndexRange): number {
  const span = range.end - range.start;
  const t = width > 0 ? Math.min(1, Math.max(0, x / width)) : 0;
  return range.start + Math.round(t * span);
}

/**
 * Returns the horizontal position of a bar.
 * @param index Bar index.
 * @param width Drawing width.
 * @param range Bars shown.
 * @return X coordinate.
 */
export function indexToX(
  index: number,
  width: number,
  range: IndexRange
): number {
  const span = range.end - range.start || 1;
  return ((index - range.start) / span) * width;
}

/** Statistics of a zoomed range. */
export interface RangeStats {
  /** First bar start. */
  fromMs: number;
  /** Last bar start. */
  toMs: number;
  /** Equity change over the range. */
  pnl: number;
  /** `pnl` in percent of the equity at the range's start. */
  pnlPct: number;
  /** Largest fall from a peak inside the range, zero or more. */
  maxDrawdown: number;
  /** `maxDrawdown` in percent of that peak. */
  maxDrawdownPct: number;
  /** Trades closed inside the range. */
  trades: number;
}

/**
 * Returns the statistics of bars `range` of a report.
 * @param report Report.
 * @param range Bars, both ends included.
 * @return Statistics, or null for an empty range.
 */
export function rangeStats(
  report: BacktestReport,
  range: IndexRange
): RangeStats | null {
  const points = report.equity.slice(range.start, range.end + 1);
  const first = points[0];
  const last = points.at(-1);
  if (!first || !last) return null;
  let peak = first.equity;
  let maxDrawdown = 0;
  let maxDrawdownPct = 0;
  for (const point of points) {
    peak = Math.max(peak, point.equity);
    const fall = peak - point.equity;
    if (fall > maxDrawdown) {
      maxDrawdown = fall;
      maxDrawdownPct = peak > 0 ? (fall / peak) * 100 : 0;
    }
  }
  const trades = report.trades.filter(
    trade =>
      trade.exit_time_ms !== null &&
      trade.exit_time_ms >= first.time_ms &&
      trade.exit_time_ms <= last.time_ms
  ).length;
  const pnl = last.equity - first.equity;
  return {
    fromMs: first.time_ms,
    toMs: last.time_ms,
    pnl,
    pnlPct: first.equity ? (pnl / first.equity) * 100 : 0,
    maxDrawdown,
    maxDrawdownPct,
    trades,
  };
}

/**
 * Returns the trades closed on a bar, for the chart's tooltip.
 * @param trades Report trades.
 * @param timeMs Bar start.
 * @return Trades whose exit is on that bar.
 */
export function tradesClosedAt(
  trades: readonly BacktestTradeRow[],
  timeMs: number
): BacktestTradeRow[] {
  return trades.filter(trade => trade.exit_time_ms === timeMs);
}

/** One shaded run-up/drawdown band of the equity chart. */
export interface PeriodBand {
  /** First bar. */
  start: number;
  /** Last bar. */
  end: number;
  /** True when the equity curve rose over the band. */
  up: boolean;
}

/**
 * Returns the equity curve's run-up and drawdown periods as bar-index
 * bands, clamped to the curve, for shading the chart.
 * @param report Report.
 * @return Bands in the curve's order.
 */
export function periodBands(report: BacktestReport): PeriodBand[] {
  const last = report.equity.length - 1;
  return report.periods
    .map(period => ({
      start: Math.max(0, Math.min(last, period.start_bar)),
      end: Math.max(0, Math.min(last, period.end_bar)),
      up: period.up,
    }))
    .filter(band => band.end >= band.start);
}

/**
 * Returns the bars of the worst close-to-close drawdown: from its peak to
 * its trough, for highlighting.
 * @param report Report.
 * @return Range, or null without a drawdown.
 */
export function worstDrawdown(report: BacktestReport): IndexRange | null {
  let trough = -1;
  let deepest = 0;
  report.equity.forEach((point, i) => {
    if (point.drawdown > deepest) {
      deepest = point.drawdown;
      trough = i;
    }
  });
  if (trough < 0) return null;
  let start = trough;
  while (start > 0 && (report.equity[start]?.drawdown ?? 0) > 0) {
    start -= 1;
  }
  return {start, end: trough};
}
