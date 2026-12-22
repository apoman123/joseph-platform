/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Monthly-returns heatmap of the backtest analytics panel:
 * a year × month grid whose cells are colored on a diverging scale
 * (green positive, red negative) with the return value labeled in each
 * cell. Built from the contract's `monthly_returns` map keyed by
 * `YYYY-MM`. Plain DOM grid, no SVG needed; styling per the terminal's
 * CSS-module conventions.
 */

'use client';

import {useMemo, type ReactNode} from 'react';
import type {AnalyticsBundle} from '../contract';
import {translate} from '@joseph/i18n';
import {formatSeriesValue} from '../format';
import styles from './charts.module.css';

/** Short month labels, index 0 = January. */
const MONTH_LABELS = [
  'Jan',
  'Feb',
  'Mar',
  'Apr',
  'May',
  'Jun',
  'Jul',
  'Aug',
  'Sep',
  'Oct',
  'Nov',
  'Dec',
] as const;

/** One heatmap cell: a year row entry for one month. */
export interface HeatCell {
  /** The `YYYY-MM` key, or null for a month the run never covered. */
  monthKey: string | null;
  /** The return fraction, or null when the month is missing. */
  value: number | null;
}

/** One rendered heatmap row. */
export interface HeatRow {
  /** The calendar year. */
  year: number;
  /** The twelve cells, January first. */
  cells: HeatCell[];
}

/**
 * Builds the year × month grid from the contract map.
 * @param monthly The `YYYY-MM` → return map.
 * @return Rows sorted by year ascending, each with twelve cells.
 */
export function buildHeatmap(
  monthly: Readonly<Record<string, number>>
): HeatRow[] {
  const byYear = new Map<number, Map<number, number>>();
  for (const [key, value] of Object.entries(monthly)) {
    const match = /^(\d{4})-(\d{2})$/.exec(key);
    if (match === null) continue;
    const year = Number(match[1]);
    const month = Number(match[2]);
    if (month < 1 || month > 12 || !Number.isFinite(value)) continue;
    const months = byYear.get(year) ?? new Map<number, number>();
    months.set(month, value);
    byYear.set(year, months);
  }
  const years = [...byYear.keys()].sort((a, b) => a - b);
  return years.map(year => {
    const months = byYear.get(year) ?? new Map<number, number>();
    const cells: HeatCell[] = [];
    for (let month = 1; month <= 12; month += 1) {
      const key = `${year}-${String(month).padStart(2, '0')}`;
      const value = months.get(month);
      cells.push({
        monthKey: value === undefined ? null : key,
        value: value ?? null,
      });
    }
    return {year, cells};
  });
}

/**
 * Returns the cell intensity class for one return, on a five-step
 * diverging scale keyed to the run's largest absolute month.
 * @param value The return fraction.
 * @param maxAbs The largest absolute return in the map.
 * @return A CSS-module class name from `styles.heatLevel*`.
 */
export function heatLevel(value: number, maxAbs: number): string {
  if (maxAbs <= 0) return styles.heatLevel0 ?? '';
  const share = Math.min(1, Math.abs(value) / maxAbs);
  const step = Math.min(4, Math.max(1, Math.ceil(share * 4)));
  const sign = value >= 0 ? 'pos' : 'neg';
  return styles[`heatLevel${sign}${step}`] ?? '';
}

/** Props of the heatmap chart. */
export interface HeatmapChartProps {
  /** The bundle whose monthly returns render. */
  bundle: AnalyticsBundle;
}

/**
 * Renders the monthly-returns heatmap, or a placeholder card when the
 * run produced no monthly returns.
 * @param props Chart props.
 * @return The chart element.
 */
export function HeatmapChart(props: HeatmapChartProps): ReactNode {
  const monthly = props.bundle.series.monthly_returns;

  const {rows, maxAbs} = useMemo(() => {
    const rows = buildHeatmap(monthly);
    let maxAbs = 0;
    for (const row of rows) {
      for (const cell of row.cells) {
        if (cell.value !== null && Math.abs(cell.value) > maxAbs) {
          maxAbs = Math.abs(cell.value);
        }
      }
    }
    return {rows, maxAbs};
  }, [monthly]);

  if (rows.length === 0) {
    return (
      <figure className={styles.card} data-testid="heatmap-chart">
        <figcaption className={styles.chartTitle}>
          {translate('Monthly returns', 'features-other')}
        </figcaption>
        <div className={styles.emptyState} data-testid="heatmap-empty">
          {translate('No monthly returns in this run.', 'features-other')}
        </div>
      </figure>
    );
  }

  return (
    <figure className={styles.card} data-testid="heatmap-chart">
      <div className={styles.chartHeader}>
        <figcaption className={styles.chartTitle}>
          {translate('Monthly returns', 'features-other')}
        </figcaption>
        <span className={styles.stat}>
          {translate(
            'worst month {{worst}} · best month {{best}}',
            'features-other',
            {
              worst: formatSeriesValue(-maxAbs, 'pct', ''),
              best: formatSeriesValue(maxAbs, 'pct', ''),
            }
          )}
        </span>
      </div>
      <div
        className={styles.heatmapGrid}
        role="table"
        aria-label={translate('Monthly returns heatmap', 'features-other')}
        data-testid="heatmap-grid"
      >
        <div className={styles.heatmapHeadRow} role="row">
          <span className={styles.heatmapRowLabel} role="columnheader" />
          {MONTH_LABELS.map(label => (
            <span
              key={label}
              className={styles.heatmapHeadCell}
              role="columnheader"
            >
              {label}
            </span>
          ))}
        </div>
        {rows.map(row => (
          <div key={row.year} className={styles.heatmapRow} role="row">
            <span className={styles.heatmapRowLabel} role="rowheader">
              {row.year}
            </span>
            {row.cells.map(cell => (
              <span
                key={cell.monthKey ?? `missing-${row.year}`}
                role="cell"
                aria-label={
                  cell.value === null
                    ? translate('no data', 'features-other')
                    : `${cell.monthKey}: ${formatSeriesValue(cell.value, 'pct', '')}`
                }
                title={
                  cell.value === null
                    ? `${cell.monthKey ?? ''} — no data`
                    : `${cell.monthKey}: ${formatSeriesValue(cell.value, 'pct', '')}`
                }
                className={
                  cell.value === null
                    ? styles.heatmapMissing
                    : `${styles.heatmapCell} ${heatLevel(cell.value, maxAbs)}`
                }
              >
                {cell.value === null
                  ? '·'
                  : formatSeriesValue(cell.value, 'pct', '')}
              </span>
            ))}
          </div>
        ))}
      </div>
    </figure>
  );
}
