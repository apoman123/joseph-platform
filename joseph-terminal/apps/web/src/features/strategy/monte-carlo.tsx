/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The Strategy Report's Monte Carlo fan chart, the Joseph
 * extension beyond TradingView: the closed trades' profits are fixed but
 * their order is unknown, so the report permutes the order and this chart
 * shows the equity fan — the P5, median and P95 after each trade — with
 * the risk of ruin and the final-equity and max-drawdown distributions.
 */

'use client';
import type {BacktestMonteCarlo} from '@joseph/contracts';
import {translate} from '@joseph/i18n';
import {useRef, useState, type ReactNode} from 'react';
import {formatMoney, formatPercent} from './report-model';
import styles from './report.module.css';

/** Drawing width of the SVG coordinate system. */
const WIDTH = 1000;

/** Height of the fan area. */
const HEIGHT = 200;

/** Props of the Monte Carlo chart. */
export interface MonteCarloChartProps {
  /** The report's Monte Carlo analytics, null without closed trades. */
  mc: BacktestMonteCarlo | null;
  /** Account currency code. */
  currency: string;
}

/**
 * Maps a trade index to the chart's X coordinate.
 * @param index Trade index, 0 = initial capital.
 * @param n Number of trades.
 * @return X in SVG units.
 */
function indexToX(index: number, n: number): number {
  return n === 0 ? 0 : (index / n) * WIDTH;
}

/**
 * Builds an SVG polyline of one band across the trade indexes.
 * @param values Band values by trade index.
 * @param n Number of trades.
 * @param y Maps a value to Y.
 * @return Points attribute.
 */
function polyline(
  values: readonly number[],
  n: number,
  y: (value: number) => number
): string {
  const out: string[] = [];
  for (let i = 0; i <= n; i += 1) {
    const value = values[i];
    if (value === undefined || !Number.isFinite(value)) continue;
    out.push(`${indexToX(i, n).toFixed(1)},${y(value).toFixed(1)}`);
  }
  return out.join(' ');
}

/**
 * Builds the P5–P95 band polygon: P95 forward, then P5 backwards.
 * @param p5 The P5 band.
 * @param p95 The P95 band.
 * @param n Number of trades.
 * @param y Maps a value to Y.
 * @return Points attribute.
 */
function bandPolygon(
  p5: readonly number[],
  p95: readonly number[],
  n: number,
  y: (value: number) => number
): string {
  const forward = polyline(p95, n, y);
  const back: string[] = [];
  for (let i = n; i >= 0; i -= 1) {
    const value = p5[i];
    if (value === undefined || !Number.isFinite(value)) continue;
    back.push(`${indexToX(i, n).toFixed(1)},${y(value).toFixed(1)}`);
  }
  return `${forward} ${back.join(' ')}`;
}

/**
 * Renders the Monte Carlo fan chart: the risk of ruin, the final-equity
 * and max-drawdown distributions, and the equity fan of the permuted
 * trade orders. Null analytics render the empty note.
 * @param props The analytics and the currency.
 * @return Element.
 */
export function MonteCarloChart({
  mc,
  currency,
}: MonteCarloChartProps): ReactNode {
  const svg = useRef<SVGSVGElement>(null);
  const [hover, setHover] = useState<number | null>(null);
  const n = mc ? Math.max(0, mc.bands.p50.length - 1) : 0;
  const all = mc
    ? [...mc.bands.p5, ...mc.bands.p50, ...mc.bands.p95].filter(Number.isFinite)
    : [];
  const lo = all.length ? Math.min(...all) : 0;
  let hi = all.length ? Math.max(...all) : 1;
  if (hi <= lo) hi = lo + 1;
  const span = hi - lo;
  const money = (value: number) => formatMoney(value, currency);
  const y = (value: number) => HEIGHT - ((value - lo) / span) * HEIGHT;
  if (!mc || n === 0) {
    return (
      <p className="j-muted" data-testid="monte-carlo-empty">
        {translate('No closed trades to permute.', 'features-other')}
      </p>
    );
  }
  const hovered = hover === null ? null : {index: hover};
  return (
    <div className={styles.equity} data-testid="monte-carlo">
      <div className={styles.equityToolbar}>
        <div
          className={styles.legend}
          aria-label={translate('Monte Carlo bands', 'features-other')}
        >
          {(
            [
              ['P5', styles.swatchMcEdge],
              ['Median', styles.swatchMcMedian],
              ['P95', styles.swatchMcEdge],
            ] as const
          ).map(([label, swatch]) => (
            <span key={label} className={styles.swatchLegend}>
              <span
                className={`${styles.swatch} ${swatch}`}
                aria-hidden="true"
              />
              {label}
            </span>
          ))}
        </div>
        <span className={styles.grow} />
        <span className={styles.sub}>
          {translate('{{count}} draws, seed {{seed}}', 'features-other', {
            count: mc.draws,
            seed: mc.seed,
          })}
        </span>
      </div>
      <div className={styles.mcTiles} data-testid="monte-carlo-tiles">
        <div className={styles.tile}>
          {translate('Risk of ruin', 'features-other')}
          <span className={styles.sub}>
            {translate(
              '{{percent}} of draws at or below zero',
              'features-other',
              {
                percent: formatPercent(mc.risk_of_ruin * 100),
              }
            )}
          </span>
        </div>
        <div className={styles.tile}>
          {translate('Final equity {{value}}', 'features-other', {
            value: money(mc.final_equity.p50),
          })}
          <span className={styles.sub}>
            P5 {money(mc.final_equity.p5)} · P95 {money(mc.final_equity.p95)}
          </span>
        </div>
        <div className={styles.tile}>
          {translate('Max drawdown {{value}}', 'features-other', {
            value: money(mc.max_drawdown.p50),
          })}
          <span className={styles.sub}>
            P5 {money(mc.max_drawdown.p5)} · P95 {money(mc.max_drawdown.p95)}
          </span>
        </div>
      </div>
      <div className={styles.plot}>
        <svg
          ref={svg}
          className={styles.mcSvg}
          viewBox={`0 0 ${WIDTH} ${HEIGHT}`}
          preserveAspectRatio="none"
          role="img"
          aria-label={translate(
            'Monte Carlo equity fan chart',
            'features-other'
          )}
          data-testid="monte-carlo-svg"
          onPointerMove={e => {
            const box = svg.current?.getBoundingClientRect();
            if (!box || box.width <= 0) return;
            const frac = (e.clientX - box.left) / box.width;
            setHover(Math.min(n, Math.max(0, Math.round(frac * n))));
          }}
          onPointerLeave={() => void setHover(null)}
        >
          <polygon
            className={styles.mcBand}
            points={bandPolygon(mc.bands.p5, mc.bands.p95, n, y)}
          />
          <polyline
            className={styles.mcEdge}
            points={polyline(mc.bands.p5, n, y)}
            vectorEffect="non-scaling-stroke"
          />
          <polyline
            className={styles.mcEdge}
            points={polyline(mc.bands.p95, n, y)}
            vectorEffect="non-scaling-stroke"
          />
          <polyline
            className={styles.mcMedian}
            points={polyline(mc.bands.p50, n, y)}
            vectorEffect="non-scaling-stroke"
          />
          {hovered && (
            <line
              className={styles.cursor}
              x1={indexToX(hovered.index, n)}
              x2={indexToX(hovered.index, n)}
              y1={0}
              y2={HEIGHT}
              vectorEffect="non-scaling-stroke"
            />
          )}
        </svg>
        <div className={styles.axis} aria-hidden="true">
          <span>{money(hi)}</span>
          <span>{money(lo)}</span>
        </div>
      </div>
      <div className={styles.dates} aria-hidden="true">
        <span>{translate('0 trades', 'features-other')}</span>
        <span>
          {translate('{{count}} trades', 'features-other', {count: n})}
        </span>
      </div>
      {hovered && (
        <div className={styles.tooltip} data-testid="monte-carlo-tooltip">
          <span>
            {translate(
              'After {{index}} of {{total}} trades',
              'features-other',
              {
                index: hovered.index,
                total: n,
              }
            )}
          </span>
          <span>P5 {money(mc.bands.p5[hovered.index] ?? Number.NaN)}</span>
          <span>Median {money(mc.bands.p50[hovered.index] ?? Number.NaN)}</span>
          <span>P95 {money(mc.bands.p95[hovered.index] ?? Number.NaN)}</span>
        </div>
      )}
    </div>
  );
}
