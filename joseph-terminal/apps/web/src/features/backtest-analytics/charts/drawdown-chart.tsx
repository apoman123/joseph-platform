/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Drawdown underwater chart of the backtest analytics
 * panel: a filled area between the drawdown curve and the zero baseline,
 * deepest point highlighted, hover tooltip with date and depth. Hand-
 * written SVG per the terminal's generic (non-LWC) chart stack.
 */

'use client';

import {
  useMemo,
  useRef,
  useState,
  type PointerEvent,
  type ReactNode,
} from 'react';
import type {AnalyticsBundle} from '../contract';
import {
  areaPath,
  dateLabel,
  nearestIndex,
  pointAt,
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
const HEIGHT = 220;
const PAD_LEFT = 56;
const PAD_RIGHT = 12;
const PAD_TOP = 10;
const PAD_BOTTOM = 24;

/** Props of the drawdown chart. */
export interface DrawdownChartProps {
  /** The bundle whose drawdown series renders. */
  bundle: AnalyticsBundle;
}

/**
 * Renders the underwater drawdown area chart. Drawdown values are
 * negative (or zero) fractions; the chart always renders on a linear
 * scale anchored at zero. An empty series renders a placeholder card.
 * @param props Chart props.
 * @return The chart element.
 */
export function DrawdownChart(props: DrawdownChartProps): ReactNode {
  const [hoverIndex, setHoverIndex] = useState<number | null>(null);
  const svgRef = useRef<SVGSVGElement | null>(null);
  const series = props.bundle.series.drawdown;

  const innerWidth = WIDTH - PAD_LEFT - PAD_RIGHT;
  const innerHeight = HEIGHT - PAD_TOP - PAD_BOTTOM;

  const geometry = useMemo(() => {
    const bounds = valueExtent(series, false);
    const maxDepth = Math.min(bounds.min, 0);
    const toY = (value: number): number =>
      PAD_TOP + yScale(maxDepth, 0, innerHeight, false)(value);
    return {
      areaPath: areaPath(series, innerWidth, toY, 0),
      toY,
      yTicks: ticks(maxDepth, 0, 4)
        .filter(value => value <= 0)
        .map(value => ({value, y: toY(value)})),
      deepest: series.reduce(
        (worst, point) => (point[1] < worst[1] ? point : worst),
        pointAt(series, 0)
      ),
    };
  }, [series, innerWidth, innerHeight]);

  const onMove = (event: PointerEvent<SVGSVGElement>): void => {
    const svg = svgRef.current;
    if (svg === null || series.length === 0) return;
    const rect = svg.getBoundingClientRect();
    if (rect.width === 0) return;
    const plotLeft = (PAD_LEFT / WIDTH) * rect.width;
    const plotWidth = (innerWidth / WIDTH) * rect.width;
    if (plotWidth === 0) return;
    setHoverIndex(
      nearestIndex(series, (event.clientX - rect.left - plotLeft) / plotWidth)
    );
  };

  if (series.length === 0) {
    return (
      <figure className={styles.card} data-testid="drawdown-chart">
        <figcaption className={styles.chartTitle}>
          {translate('Drawdown', 'features-other')}
        </figcaption>
        <div className={styles.emptyState} data-testid="drawdown-empty">
          {translate('No drawdown series in this run.', 'features-other')}
        </div>
      </figure>
    );
  }

  const deepest = geometry.deepest;

  return (
    <figure className={styles.card} data-testid="drawdown-chart">
      <div className={styles.chartHeader}>
        <figcaption className={styles.chartTitle}>
          {translate('Drawdown (underwater)', 'features-other')}
        </figcaption>
        <span className={styles.stat}>
          {translate('max {{value}} on {{date}}', 'features-other', {
            value: formatSeriesValue(deepest[1], 'pct', ''),
            date: dateLabel(deepest[0]),
          })}
        </span>
      </div>
      <svg
        ref={svgRef}
        viewBox={`0 0 ${WIDTH} ${HEIGHT}`}
        className={styles.chartSvg}
        role="img"
        aria-label={translate('Drawdown underwater chart', 'features-other')}
        data-testid="drawdown-svg"
        onPointerMove={onMove}
        onPointerLeave={() => void setHoverIndex(null)}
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
              {formatSeriesValue(tick.value, 'pct', '')}
            </text>
          </g>
        ))}
        <path d={geometry.areaPath} className={styles.drawdownArea} />
        <line
          x1={PAD_LEFT}
          x2={WIDTH - PAD_RIGHT}
          y1={geometry.toY(0)}
          y2={geometry.toY(0)}
          className={styles.axisLine}
        />
        {hoverIndex !== null && (
          <line
            x1={PAD_LEFT + xAt(hoverIndex, series.length, innerWidth)}
            x2={PAD_LEFT + xAt(hoverIndex, series.length, innerWidth)}
            y1={PAD_TOP}
            y2={HEIGHT - PAD_BOTTOM}
            className={styles.crosshair}
            data-testid="drawdown-crosshair"
          />
        )}
      </svg>
      <div className={styles.chartFooter}>
        <span>{dateLabel(pointAt(series, 0)[0])}</span>
        <span>{dateLabel(pointAt(series, series.length - 1)[0])}</span>
      </div>
      {hoverIndex !== null && (
        <div className={styles.tooltip} data-testid="drawdown-tooltip">
          <div className={styles.tooltipDate}>
            {dateLabel(pointAt(series, hoverIndex)[0])}
          </div>
          <div>
            Drawdown{' '}
            {formatSeriesValue(pointAt(series, hoverIndex)[1], 'pct', '')}
          </div>
        </div>
      )}
    </figure>
  );
}
