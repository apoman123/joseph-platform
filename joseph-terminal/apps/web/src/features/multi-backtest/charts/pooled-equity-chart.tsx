/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The pooled-equity line of the Multi Report summary: a
 * hand-written SVG polyline over the bundle's `[time_ms, equity]` points,
 * with y-axis ticks, the window's date range and the stride-sampling note
 * when the bundle truncated the curve. Geometry reuses the analytics
 * chart-model helpers like every other terminal chart.
 */

'use client';
import {translate} from '@joseph/i18n';
import type {ReactNode} from 'react';
import {
  dateLabel,
  polyline,
  ticks,
  valueExtent,
  yScale,
} from '../../backtest-analytics/chart-model';
import type {SeriesPoint} from '../../backtest-analytics/contract';
import {fixed} from '../multi-report-model';
import styles from '../multi.module.css';

/** Plot geometry in viewBox units. */
const WIDTH = 720;
const HEIGHT = 240;
const PAD_LEFT = 64;
const PAD_RIGHT = 12;
const PAD_TOP = 10;
const PAD_BOTTOM = 26;

/** Props of the pooled-equity chart. */
export interface PooledEquityChartProps {
  /** Finite pooled-equity points, oldest first. */
  points: SeriesPoint[];
  /** Whether the bundle stride-sampled the curve to its cap. */
  truncated: boolean;
}

/**
 * Renders the pooled equity curve, or an empty note when the bundle
 * carries no finite points.
 * @param props Chart props.
 * @return Element.
 */
export function PooledEquityChart({
  points,
  truncated,
}: PooledEquityChartProps): ReactNode {
  if (points.length === 0) {
    return (
      <figure className={styles.chartCard} data-testid="pooled-equity-chart">
        <figcaption className={styles.chartTitle}>
          {translate('Pooled equity', 'features-other')}
        </figcaption>
        <p className="j-muted" data-testid="pooled-equity-empty">
          {translate(
            'The bundle carries no pooled equity points.',
            'features-other'
          )}
        </p>
      </figure>
    );
  }
  const innerWidth = WIDTH - PAD_LEFT - PAD_RIGHT;
  const innerHeight = HEIGHT - PAD_TOP - PAD_BOTTOM;
  const bounds = valueExtent(points, false);
  const toY = (value: number): number =>
    PAD_TOP + yScale(bounds.min, bounds.max, innerHeight, false)(value);
  const path = polyline(points, innerWidth, toY);
  const yTicks = ticks(bounds.min, bounds.max, 4);
  const first = points[0];
  const last = points[points.length - 1];
  return (
    <figure className={styles.chartCard} data-testid="pooled-equity-chart">
      <figcaption className={styles.chartTitle}>
        {translate('Pooled equity', 'features-other')}
      </figcaption>
      {truncated && (
        <p className="j-muted" data-testid="pooled-equity-truncated">
          {translate(
            'The curve was stride-sampled to the bundle cap of 5,000 points.',
            'features-other'
          )}
        </p>
      )}
      <svg
        className={styles.chartSvg}
        viewBox={`0 0 ${WIDTH} ${HEIGHT}`}
        role="img"
        aria-label={translate('Pooled equity curve', 'features-other')}
      >
        {yTicks.map(tick => (
          <g key={tick}>
            <line
              className={styles.chartGrid}
              x1={PAD_LEFT}
              x2={WIDTH - PAD_RIGHT}
              y1={toY(tick)}
              y2={toY(tick)}
            />
            <text
              className={styles.chartTick}
              x={PAD_LEFT - 6}
              y={toY(tick) + 3}
              textAnchor="end"
            >
              {fixed(tick, 0)}
            </text>
          </g>
        ))}
        <polyline
          className={styles.equityLine}
          points={path}
          data-testid="pooled-equity-line"
        />
        {first !== undefined && last !== undefined && (
          <>
            <text className={styles.chartTick} x={PAD_LEFT} y={HEIGHT - 8}>
              {dateLabel(first[0])}
            </text>
            <text
              className={styles.chartTick}
              x={WIDTH - PAD_RIGHT}
              y={HEIGHT - 8}
              textAnchor="end"
            >
              {dateLabel(last[0])}
            </text>
          </>
        )}
      </svg>
    </figure>
  );
}
