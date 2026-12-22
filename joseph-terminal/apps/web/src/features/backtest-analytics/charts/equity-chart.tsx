/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Equity-curve chart of the backtest analytics panel:
 * strategy equity against an optional benchmark on a linear or log10 y
 * scale, with a hover crosshair, tooltip values and a small log toggle.
 * Hand-written SVG per the terminal's generic (non-LWC) chart stack.
 */

'use client';

import {
  useMemo,
  useRef,
  useState,
  type PointerEvent,
  type ReactNode,
} from 'react';
import type {AnalyticsBundle, SeriesPoint} from '../contract';
import {
  dateLabel,
  logAllowed,
  nearestIndex,
  pointAt,
  polyline,
  ticks,
  valueExtent,
  xAt,
  yScale,
} from '../chart-model';
import {translate} from '@joseph/i18n';
import {formatSeriesValue} from '../format';
import styles from './charts.module.css';

/** Plot geometry in viewBox units. */
const WIDTH = 720;
const HEIGHT = 260;
const PAD_LEFT = 64;
const PAD_RIGHT = 12;
const PAD_TOP = 10;
const PAD_BOTTOM = 26;

/** Props of the equity chart. */
export interface EquityChartProps {
  /** The bundle whose equity and (optional) benchmark series render. */
  bundle: AnalyticsBundle;
}

/** One hover sample: plot index, timestamp and the visible values. */
interface HoverSample {
  index: number;
  ts: number;
  equity: number;
  benchmark: number | null;
}

/**
 * Renders the equity curve, overlaid with the benchmark when the run has
 * one. An empty equity series renders a placeholder card instead of the
 * chart; a missing benchmark renders a single line.
 * @param props Chart props.
 * @return The chart element.
 */
export function EquityChart(props: EquityChartProps): ReactNode {
  const [log, setLog] = useState(false);
  const [hover, setHover] = useState<HoverSample | null>(null);
  const svgRef = useRef<SVGSVGElement | null>(null);
  const equity = props.bundle.series.equity;
  const benchmark = props.bundle.series.benchmark_equity;
  const hasBenchmark = benchmark !== null && benchmark.length > 0;

  const innerWidth = WIDTH - PAD_LEFT - PAD_RIGHT;
  const innerHeight = HEIGHT - PAD_TOP - PAD_BOTTOM;

  const geometry = useMemo(() => {
    const overlay: readonly SeriesPoint[] =
      hasBenchmark && benchmark !== null ? benchmark : [];
    const canLog = logAllowed(
      overlay.length > 0 ? [equity, overlay] : [equity]
    );
    const useLog = log && canLog;
    const pooled: SeriesPoint[] = [...equity, ...overlay];
    const bounds = valueExtent(pooled, useLog);
    const toY = (value: number): number =>
      PAD_TOP + yScale(bounds.min, bounds.max, innerHeight, useLog)(value);
    const toX = (index: number, count: number): number =>
      PAD_LEFT + xAt(index, count, innerWidth);
    return {
      canLog,
      useLog,
      toX,
      toY,
      equityPath: polyline(equity, innerWidth, toY),
      benchmarkPath:
        hasBenchmark && benchmark !== null
          ? polyline(benchmark, innerWidth, toY)
          : '',
      yTicks: ticks(bounds.min, bounds.max, 5).map(value => ({
        value,
        y: toY(value),
      })),
    };
  }, [equity, benchmark, hasBenchmark, log, innerWidth, innerHeight]);

  const onMove = (event: PointerEvent<SVGSVGElement>): void => {
    const svg = svgRef.current;
    if (svg === null || equity.length === 0) return;
    const rect = svg.getBoundingClientRect();
    if (rect.width === 0) return;
    const plotLeft = (PAD_LEFT / WIDTH) * rect.width;
    const plotWidth = (innerWidth / WIDTH) * rect.width;
    if (plotWidth === 0) return;
    const ratio = (event.clientX - rect.left - plotLeft) / plotWidth;
    const index = nearestIndex(equity, ratio);
    const hit = pointAt(equity, index);
    const overlay: readonly SeriesPoint[] =
      hasBenchmark && benchmark !== null ? benchmark : [];
    const benchmarkHit =
      overlay.length > 0
        ? pointAt(overlay, nearestIndex(overlay, ratio))
        : null;
    setHover({
      index,
      ts: hit[0],
      equity: hit[1],
      benchmark: benchmarkHit === null ? null : benchmarkHit[1],
    });
  };

  if (equity.length === 0) {
    return (
      <figure className={styles.card} data-testid="equity-chart">
        <figcaption className={styles.chartTitle}>
          {translate('Equity curve', 'features-other')}
        </figcaption>
        <div className={styles.emptyState} data-testid="equity-empty">
          {translate('No equity series in this run.', 'features-other')}
        </div>
      </figure>
    );
  }

  const currency = props.bundle.meta.currency;
  const overlayCount =
    hasBenchmark && benchmark !== null ? benchmark.length : 0;

  return (
    <figure className={styles.card} data-testid="equity-chart">
      <div className={styles.chartHeader}>
        <figcaption className={styles.chartTitle}>
          {hasBenchmark
            ? translate('Equity vs benchmark', 'features-other')
            : translate('Equity curve', 'features-other')}
        </figcaption>
        <div className={styles.legend}>
          <span className={styles.key}>
            <span className={styles.swatchEquity} aria-hidden="true" />
            {props.bundle.meta.symbol}
          </span>
          {hasBenchmark && (
            <span className={styles.key}>
              <span className={styles.swatchBenchmark} aria-hidden="true" />
              {props.bundle.meta.benchmark_symbol ??
                translate('Benchmark', 'features-other')}
            </span>
          )}
        </div>
        <label className={styles.toggle}>
          <input
            type="checkbox"
            checked={geometry.useLog}
            disabled={!geometry.canLog}
            data-testid="equity-log-toggle"
            onChange={event => void setLog(event.target.checked)}
          />
          <span>{translate('log', 'features-other')}</span>
        </label>
      </div>
      <svg
        ref={svgRef}
        viewBox={`0 0 ${WIDTH} ${HEIGHT}`}
        className={styles.chartSvg}
        role="img"
        aria-label={translate('Equity curve chart', 'features-other')}
        data-testid="equity-svg"
        onPointerMove={onMove}
        onPointerLeave={() => void setHover(null)}
      >
        {geometry.yTicks.map(tick => (
          <g key={tick.value}>
            <line
              x1={PAD_LEFT}
              x2={WIDTH - PAD_RIGHT}
              y1={tick.y}
              y2={tick.y}
              className={styles.gridLine}
            />
            <text
              x={PAD_LEFT - 8}
              y={tick.y + 4}
              textAnchor="end"
              className={styles.axisText}
            >
              {formatSeriesValue(tick.value, 'currency', currency)}
            </text>
          </g>
        ))}
        {geometry.benchmarkPath !== '' && (
          <polyline
            points={geometry.benchmarkPath}
            className={styles.benchmarkLine}
            data-testid="benchmark-line"
          />
        )}
        <polyline
          points={geometry.equityPath}
          className={styles.equityLine}
          data-testid="equity-line"
        />
        {hover !== null && (
          <line
            x1={geometry.toX(hover.index, equity.length)}
            x2={geometry.toX(hover.index, equity.length)}
            y1={PAD_TOP}
            y2={HEIGHT - PAD_BOTTOM}
            className={styles.crosshair}
            data-testid="equity-crosshair"
          />
        )}
        <line
          x1={PAD_LEFT}
          x2={WIDTH - PAD_RIGHT}
          y1={HEIGHT - PAD_BOTTOM}
          y2={HEIGHT - PAD_BOTTOM}
          className={styles.axisLine}
        />
      </svg>
      <div className={styles.chartFooter}>
        <span>{dateLabel(pointAt(equity, 0)[0])}</span>
        <span>{dateLabel(pointAt(equity, equity.length - 1)[0])}</span>
        <span>
          {translate('{{count}} bars', 'features-other', {
            count: equity.length,
          })}
          {overlayCount > 0
            ? translate(' · {{count}} benchmark bars', 'features-other', {
                count: overlayCount,
              })
            : ''}
        </span>
      </div>
      {hover !== null && (
        <div className={styles.tooltip} data-testid="equity-tooltip">
          <div className={styles.tooltipDate}>{dateLabel(hover.ts)}</div>
          <div>
            {props.bundle.meta.symbol}:{' '}
            {formatSeriesValue(hover.equity, 'currency', currency)}
          </div>
          {hover.benchmark !== null && (
            <div>
              {props.bundle.meta.benchmark_symbol ??
                translate('Benchmark', 'features-other')}
              {': '}
              {formatSeriesValue(hover.benchmark, 'currency', currency)}
            </div>
          )}
        </div>
      )}
    </figure>
  );
}
