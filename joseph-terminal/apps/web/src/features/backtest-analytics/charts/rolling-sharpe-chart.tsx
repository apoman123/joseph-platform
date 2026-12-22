/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Rolling-Sharpe line chart of the backtest analytics
 * panel: the trailing Sharpe ratio over time with a zero reference line
 * and hover tooltip. Hand-written SVG per the terminal's generic (non-
 * LWC) chart stack.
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
  dateLabel,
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
const HEIGHT = 200;
const PAD_LEFT = 44;
const PAD_RIGHT = 12;
const PAD_TOP = 10;
const PAD_BOTTOM = 24;

/** Props of the rolling-Sharpe chart. */
export interface RollingSharpeChartProps {
  /** The bundle whose rolling-Sharpe series renders. */
  bundle: AnalyticsBundle;
}

/**
 * Renders the rolling-Sharpe line. The y scale always spans zero so the
 * reference line is visible; an empty series renders a placeholder card.
 * @param props Chart props.
 * @return The chart element.
 */
export function RollingSharpeChart(props: RollingSharpeChartProps): ReactNode {
  const [hoverIndex, setHoverIndex] = useState<number | null>(null);
  const svgRef = useRef<SVGSVGElement | null>(null);
  const series = props.bundle.series.rolling_sharpe;

  const innerWidth = WIDTH - PAD_LEFT - PAD_RIGHT;
  const innerHeight = HEIGHT - PAD_TOP - PAD_BOTTOM;

  const geometry = useMemo(() => {
    const bounds = valueExtent(series, false);
    const min = Math.min(bounds.min, 0);
    const max = Math.max(bounds.max, 0);
    const toY = (value: number): number =>
      PAD_TOP + yScale(min, max, innerHeight, false)(value);
    return {
      linePath: polyline(series, innerWidth, toY),
      zeroY: toY(0),
      toY,
      yTicks: ticks(min, max, 4).map(value => ({value, y: toY(value)})),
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
      <figure className={styles.card} data-testid="rolling-sharpe-chart">
        <figcaption className={styles.chartTitle}>
          {translate('Rolling Sharpe', 'features-other')}
        </figcaption>
        <div className={styles.emptyState} data-testid="rolling-sharpe-empty">
          {translate('No rolling-Sharpe series in this run.', 'features-other')}
        </div>
      </figure>
    );
  }

  const last = pointAt(series, series.length - 1);

  return (
    <figure className={styles.card} data-testid="rolling-sharpe-chart">
      <div className={styles.chartHeader}>
        <figcaption className={styles.chartTitle}>
          {translate('Rolling Sharpe', 'features-other')}
        </figcaption>
        <span className={styles.stat}>
          {translate('latest {{value}} on {{date}}', 'features-other', {
            value: formatSeriesValue(last[1], 'ratio', ''),
            date: dateLabel(last[0]),
          })}
        </span>
      </div>
      <svg
        ref={svgRef}
        viewBox={`0 0 ${WIDTH} ${HEIGHT}`}
        className={styles.chartSvg}
        role="img"
        aria-label={translate('Rolling Sharpe chart', 'features-other')}
        data-testid="rolling-sharpe-svg"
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
              className={tick.value === 0 ? styles.zeroLine : styles.gridLine}
            />
            <text
              x={PAD_LEFT - 8}
              y={tick.y + 4}
              textAnchor="end"
              className={styles.axisText}
            >
              {formatSeriesValue(tick.value, 'ratio', '')}
            </text>
          </g>
        ))}
        <polyline
          points={geometry.linePath}
          className={styles.sharpeLine}
          data-testid="sharpe-line"
        />
        {hoverIndex !== null && (
          <line
            x1={PAD_LEFT + xAt(hoverIndex, series.length, innerWidth)}
            x2={PAD_LEFT + xAt(hoverIndex, series.length, innerWidth)}
            y1={PAD_TOP}
            y2={HEIGHT - PAD_BOTTOM}
            className={styles.crosshair}
            data-testid="sharpe-crosshair"
          />
        )}
      </svg>
      <div className={styles.chartFooter}>
        <span>{dateLabel(pointAt(series, 0)[0])}</span>
        <span>{dateLabel(last[0])}</span>
      </div>
      {hoverIndex !== null && (
        <div className={styles.tooltip} data-testid="rolling-sharpe-tooltip">
          <div className={styles.tooltipDate}>
            {dateLabel(pointAt(series, hoverIndex)[0])}
          </div>
          <div>
            Sharpe{' '}
            {formatSeriesValue(pointAt(series, hoverIndex)[1], 'ratio', '')}
          </div>
        </div>
      )}
    </figure>
  );
}
