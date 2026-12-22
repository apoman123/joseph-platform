/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The Strategy Report's rolling-window chart, the Joseph
 * extension beyond TradingView: windows of consecutive closed trades and
 * windows of consecutive bars over the equity curve, each rolled one
 * trade or one bar at a time, charted as the selected metric — Sharpe,
 * Sortino, win rate or net profit — so a run's good and bad stretches
 * are visible side by side.
 */

'use client';
import type {
  BacktestRolling,
  BacktestRollingPoint,
  BacktestRollingSeries,
} from '@joseph/contracts';
import {translate} from '@joseph/i18n';
import {useRef, useState, type ReactNode} from 'react';
import {formatMoney, formatPercent} from './report-model';
import styles from './report.module.css';

/** Drawing width of the SVG coordinate system. */
const WIDTH = 1000;

/** Height of the chart area. */
const HEIGHT = 200;

/** The metrics a rolling window can be charted by. */
const METRICS = ['sharpe', 'sortino', 'win_rate', 'net_profit'] as const;

/** A charted metric. */
type Metric = (typeof METRICS)[number];

/** Human-readable labels of the metrics. */
const LABELS: Readonly<Record<Metric, string>> = {
  sharpe: 'Sharpe',
  sortino: 'Sortino',
  win_rate: 'Win rate',
  net_profit: 'Net profit',
};

/** Props of the rolling chart. */
export interface RollingChartProps {
  /** The report's rolling analytics, null without data for a window. */
  rolling: BacktestRolling | null;
  /** Account currency code. */
  currency: string;
}

/** One charted series: its key, its points and its legend swatch. */
interface ChartedSeries {
  /** Series key shown in the legend and the tooltip. */
  key: 'trades' | 'bars';
  /** The rolling series. */
  series: BacktestRollingSeries;
  /** Legend swatch class. */
  swatch: string | undefined;
}

/**
 * Returns the `metric` value of one window point, null when undefined.
 * @param point Window point.
 * @param metric Selected metric.
 * @return Value or null.
 */
function metricValue(
  point: BacktestRollingPoint,
  metric: Metric
): number | null {
  switch (metric) {
    case 'sharpe':
      return point.sharpe;
    case 'sortino':
      return point.sortino;
    case 'win_rate':
      return point.win_rate;
    case 'net_profit':
      return point.net_profit;
    default:
      return null;
  }
}

/**
 * Builds an SVG polyline of one series, its position relative to the
 * chart's width so series of different lengths stay comparable.
 * @param points Window points.
 * @param metric Selected metric.
 * @param y Maps a value to Y.
 * @return Points attribute.
 */
function polyline(
  points: readonly BacktestRollingPoint[],
  metric: Metric,
  y: (value: number) => number
): string {
  const n = Math.max(points.length - 1, 1);
  const out: string[] = [];
  points.forEach((point, i) => {
    const value = metricValue(point, metric);
    if (value === null || !Number.isFinite(value)) return;
    out.push(`${((i / n) * WIDTH).toFixed(1)},${y(value).toFixed(1)}`);
  });
  return out.join(' ');
}

/**
 * Renders the rolling-window chart: the trade windows and the bar
 * windows as two lines of the selected metric, with a metric selector.
 * Null analytics render the empty note.
 * @param props The analytics and the currency.
 * @return Element.
 */
export function RollingChart({
  rolling,
  currency,
}: RollingChartProps): ReactNode {
  const svg = useRef<SVGSVGElement>(null);
  const [hover, setHover] = useState<number | null>(null);
  const [metric, setMetric] = useState<Metric>('sharpe');
  const available: ChartedSeries[] = rolling
    ? [
        ...(rolling.trades
          ? [
              {
                key: 'trades' as const,
                series: rolling.trades,
                swatch: styles.swatchRollTrades,
              },
            ]
          : []),
        ...(rolling.bars
          ? [
              {
                key: 'bars' as const,
                series: rolling.bars,
                swatch: styles.swatchRollBars,
              },
            ]
          : []),
      ]
    : [];
  const all = available
    .flatMap(entry =>
      entry.series.points
        .map(point => metricValue(point, metric))
        .filter(
          (value): value is number => value !== null && Number.isFinite(value)
        )
    )
    .filter(Number.isFinite);
  const lo = all.length ? Math.min(...all) : 0;
  let hi = all.length ? Math.max(...all) : 1;
  if (hi <= lo) hi = lo + 1;
  const span = hi - lo;
  const y = (value: number) => HEIGHT - ((value - lo) / span) * HEIGHT;
  const fmt = (value: number | null): string => {
    if (value === null || !Number.isFinite(value)) return '—';
    if (metric === 'win_rate') return formatPercent(value);
    if (metric === 'net_profit') return formatMoney(value, currency);
    return value.toFixed(2);
  };
  if (available.length === 0) {
    return (
      <p className="j-muted" data-testid="rolling-empty">
        {translate('Not enough data for rolling windows.', 'features-other')}
      </p>
    );
  }
  const hovered =
    hover === null
      ? null
      : available.map(entry => {
          const n = Math.max(entry.series.points.length - 1, 1);
          const index = Math.min(n, Math.max(0, Math.round(hover * n)));
          const point = entry.series.points[index];
          return {
            key: entry.key,
            point,
            value: point ? metricValue(point, metric) : null,
          };
        });
  const windows = available
    .map(entry => `${entry.key} ${entry.series.window}`)
    .join(' · ');
  return (
    <div className={styles.equity} data-testid="rolling">
      <div className={styles.equityToolbar}>
        <div
          className={styles.legend}
          aria-label={translate('Rolling windows', 'features-other')}
        >
          {available.map(entry => (
            <span key={entry.key} className={styles.swatchLegend}>
              <span
                className={`${styles.swatch} ${entry.swatch}`}
                aria-hidden="true"
              />
              {entry.key === 'trades'
                ? translate('Trade windows', 'features-other')
                : translate('Bar windows', 'features-other')}
            </span>
          ))}
        </div>
        <span className={styles.grow} />
        <div
          role="group"
          aria-label={translate('Rolling metric', 'features-other')}
          className="j-segmented"
        >
          {METRICS.map(name => (
            <button
              key={name}
              type="button"
              aria-pressed={metric === name}
              onClick={() => void setMetric(name)}
            >
              {translate(LABELS[name], 'features-other')}
            </button>
          ))}
        </div>
        <span className={styles.sub}>{windows} windows</span>
      </div>
      <div className={styles.plot}>
        <svg
          ref={svg}
          className={styles.rollingSvg}
          viewBox={`0 0 ${WIDTH} ${HEIGHT}`}
          preserveAspectRatio="none"
          role="img"
          aria-label={translate('Rolling windows chart', 'features-other')}
          data-testid="rolling-svg"
          onPointerMove={e => {
            const box = svg.current?.getBoundingClientRect();
            if (!box || box.width <= 0) return;
            setHover(
              Math.min(1, Math.max(0, (e.clientX - box.left) / box.width))
            );
          }}
          onPointerLeave={() => void setHover(null)}
        >
          {available.map(entry => (
            <polyline
              key={entry.key}
              className={
                entry.key === 'trades'
                  ? styles.rollingTrades
                  : styles.rollingBars
              }
              points={polyline(entry.series.points, metric, y)}
              vectorEffect="non-scaling-stroke"
            />
          ))}
          {hover !== null && (
            <line
              className={styles.cursor}
              x1={hover * WIDTH}
              x2={hover * WIDTH}
              y1={0}
              y2={HEIGHT}
              vectorEffect="non-scaling-stroke"
            />
          )}
        </svg>
        <div className={styles.axis} aria-hidden="true">
          <span>{fmt(hi)}</span>
          <span>{fmt(lo)}</span>
        </div>
      </div>
      {hovered && (
        <div className={styles.tooltip} data-testid="rolling-tooltip">
          {hovered.map(entry => (
            <span key={entry.key}>
              {entry.key === 'trades'
                ? translate('Trade window: {{value}}', 'features-other', {
                    value: fmt(entry.value),
                  })
                : translate('Bar window: {{value}}', 'features-other', {
                    value: fmt(entry.value),
                  })}
            </span>
          ))}
        </div>
      )}
    </div>
  );
}
