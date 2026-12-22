/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The Strategy Report's equity chart: equity, the
 * buy-and-hold overlay and the drawdown strip, each toggled from the
 * legend, in money or percent on a linear or log scale, with the
 * equity curve's run-up and drawdown periods shaded behind it. Dragging
 * across the chart zooms to that range and shows its P&L, drawdown and
 * trades; the wheel zooms too and a double-click goes back. A click
 * jumps the price chart to that bar — to the trade it closes, when one
 * closes there — and the tooltip names the trades closed on the bar
 * with their number, direction, closing time and result.
 */

'use client';
import type {BacktestReport} from '@joseph/contracts';
import {translate} from '@joseph/i18n';
import {useMemo, useRef, useState, type ReactNode} from 'react';
import {
  equitySeries,
  fitScale,
  indexAtX,
  indexToX,
  logAllowed,
  periodBands,
  rangeStats,
  scaleTicks,
  tradesClosedAt,
  valueToY,
  wheelZoom,
  worstDrawdown,
  zoomRange,
  type EquityUnit,
  type IndexRange,
} from './equity-model';
import {formatMoney, formatPercent} from './report-model';
import styles from './report.module.css';

/** Drawing width of the SVG coordinate system. */
const WIDTH = 1000;

/** Height of the equity area. */
const HEIGHT = 200;

/** Height of the drawdown strip below it. */
const STRIP = 48;

/** Pointer travel (CSS px) below which a press is a click, not a drag. */
const CLICK_PX = 4;

/** Props of the equity chart. */
export interface EquityChartProps {
  /** Report. */
  report: BacktestReport;
  /** Account currency code. */
  currency: string;
  /**
   * Shows the buy-and-hold overlay line; the header control drives it.
   * Defaults to true.
   */
  buyHoldOverlay?: boolean;
  /**
   * Shows a bar on the price chart.
   * @param timeMs Bar start, UTC ms.
   */
  onJump(timeMs: number): void;
}

/**
 * Formats a UTC date for the chart.
 * @param ms UTC epoch ms.
 * @return `YYYY-MM-DD HH:mm`.
 */
function dateText(ms: number): string {
  return new Date(ms).toISOString().slice(0, 16).replace('T', ' ');
}

/**
 * Builds an SVG polyline of values.
 * @param values Values by bar.
 * @param range Bars shown.
 * @param y Maps a value to Y.
 * @return Points attribute.
 */
function polyline(
  values: readonly number[],
  range: IndexRange,
  y: (value: number) => number
): string {
  const out: string[] = [];
  for (let i = range.start; i <= range.end; i += 1) {
    const value = values[i];
    if (value === undefined || !Number.isFinite(value)) continue;
    const yy = y(value);
    if (!Number.isFinite(yy)) continue;
    out.push(`${indexToX(i, WIDTH, range).toFixed(1)},${yy.toFixed(1)}`);
  }
  return out.join(' ');
}

/**
 * Renders the equity chart.
 * @param props Report, currency and the jump callback.
 * @return Element.
 */
export function EquityChart({
  report,
  currency,
  buyHoldOverlay = true,
  onJump,
}: EquityChartProps): ReactNode {
  const [unit, setUnit] = useState<EquityUnit>('absolute');
  const [log, setLog] = useState(false);
  const [shown, setShown] = useState({equity: true, drawdown: true});
  const [zoom, setZoom] = useState<IndexRange | null>(null);
  const [drag, setDrag] = useState<{from: number; to: number} | null>(null);
  const [hover, setHover] = useState<number | null>(null);
  const press = useRef<{x: number; index: number} | null>(null);
  const svg = useRef<SVGSVGElement>(null);
  const series = useMemo(() => equitySeries(report, unit), [report, unit]);
  const bands = useMemo(() => periodBands(report), [report]);
  const count = series.times.length;
  const full: IndexRange = {start: 0, end: Math.max(0, count - 1)};
  const range = zoom && zoom.end < count ? zoom : full;
  const visible = (values: readonly number[]) =>
    values.slice(range.start, range.end + 1);
  const lines = [
    ...(shown.equity ? visible(series.equity) : []),
    ...(buyHoldOverlay ? visible(series.buyHold) : []),
  ];
  const scale = fitScale(
    lines.length ? lines : visible(series.equity),
    log,
    unit
  );
  const canLog = logAllowed(lines, unit);
  const ddValues = visible(series.drawdown);
  const ddMin = Math.min(0, ...ddValues);
  const ddY = (value: number) =>
    HEIGHT + (ddMin < 0 ? (value / ddMin) * STRIP : 0);
  const worst = worstDrawdown(report);
  const stats = zoom ? rangeStats(report, range) : null;
  const money = (value: number) =>
    unit === 'percent' ? formatPercent(value) : formatMoney(value, currency);
  const indexAt = (clientX: number) => {
    const box = svg.current?.getBoundingClientRect();
    if (!box || box.width <= 0) return range.start;
    return indexAtX(((clientX - box.left) / box.width) * WIDTH, WIDTH, range);
  };
  if (count < 2) {
    return (
      <p className="j-muted" data-testid="equity-chart-empty">
        {translate(
          'The equity chart needs at least two bars.',
          'features-other'
        )}
      </p>
    );
  }
  const hovered = hover === null ? null : report.equity[hover];
  const closed = hovered ? tradesClosedAt(report.trades, hovered.time_ms) : [];
  return (
    <div className={styles.equity} data-testid="equity-chart">
      <div className={styles.equityToolbar}>
        <div
          role="group"
          aria-label={translate('Equity chart lines', 'features-other')}
          className={styles.legend}
        >
          {(
            [
              ['equity', 'Equity', styles.swatchEquity],
              ['drawdown', 'Drawdown', styles.swatchDrawdown],
            ] as const
          ).map(([key, label, swatch]) => (
            <button
              key={key}
              type="button"
              className="j-btn j-btn--ghost j-btn--sm"
              aria-pressed={shown[key]}
              onClick={() => void setShown(s => ({...s, [key]: !s[key]}))}
            >
              <span
                className={`${styles.swatch} ${swatch}`}
                aria-hidden="true"
              />
              {translate(label, 'features-other')}
            </button>
          ))}
        </div>
        <span className={styles.grow} />
        <div
          className="j-segmented"
          role="group"
          aria-label={translate('Equity unit', 'features-other')}
        >
          <button
            type="button"
            aria-pressed={unit === 'absolute'}
            onClick={() => void setUnit('absolute')}
          >
            {translate('Absolute', 'features-other')}
          </button>
          <button
            type="button"
            aria-pressed={unit === 'percent'}
            onClick={() => void setUnit('percent')}
          >
            {translate('Percent', 'features-other')}
          </button>
        </div>
        <label
          className="j-check"
          title={
            canLog
              ? undefined
              : translate('Log scale needs values above zero', 'features-other')
          }
        >
          <input
            type="checkbox"
            checked={log && canLog}
            disabled={!canLog}
            onChange={e => void setLog(e.target.checked)}
          />
          {translate('Log scale', 'features-other')}
        </label>
        {zoom && (
          <button
            type="button"
            className="j-btn j-btn--sm"
            onClick={() => void setZoom(null)}
          >
            {translate('Reset zoom', 'features-other')}
          </button>
        )}
      </div>
      <div className={styles.plot}>
        <svg
          ref={svg}
          className={styles.svg}
          viewBox={`0 0 ${WIDTH} ${HEIGHT + STRIP}`}
          preserveAspectRatio="none"
          role="img"
          aria-label={translate('Equity chart', 'features-other')}
          data-testid="equity-svg"
          onPointerDown={e => {
            e.currentTarget.setPointerCapture?.(e.pointerId);
            const index = indexAt(e.clientX);
            press.current = {x: e.clientX, index};
            setDrag({from: index, to: index});
          }}
          onPointerMove={e => {
            const index = indexAt(e.clientX);
            setHover(index);
            if (press.current) setDrag({from: press.current.index, to: index});
          }}
          onPointerLeave={() => void setHover(null)}
          onPointerUp={e => {
            const start = press.current;
            press.current = null;
            setDrag(null);
            if (!start) return;
            const index = indexAt(e.clientX);
            if (Math.abs(e.clientX - start.x) < CLICK_PX) {
              const time = series.times[index];
              if (time !== undefined) onJump(time);
              return;
            }
            setZoom(zoomRange(start.index, index, count));
          }}
          onDoubleClick={() => void setZoom(null)}
          onWheel={e => {
            const anchor = indexAt(e.clientX);
            setZoom(wheelZoom(range, anchor, e.deltaY < 0 ? 0.8 : 1.25, count));
          }}
        >
          {worst && worst.end >= range.start && worst.start <= range.end && (
            <rect
              className={styles.worst}
              x={indexToX(Math.max(worst.start, range.start), WIDTH, range)}
              y={HEIGHT}
              width={Math.max(
                1,
                indexToX(Math.min(worst.end, range.end), WIDTH, range) -
                  indexToX(Math.max(worst.start, range.start), WIDTH, range)
              )}
              height={STRIP}
            />
          )}
          {bands.map((band, i) => {
            if (band.end < range.start || band.start > range.end) return null;
            const left = indexToX(
              Math.max(band.start, range.start),
              WIDTH,
              range
            );
            const right = indexToX(Math.min(band.end, range.end), WIDTH, range);
            return (
              <rect
                key={`period-${i}`}
                className={band.up ? styles.periodUp : styles.periodDown}
                data-testid="equity-period-band"
                x={left}
                y={0}
                width={Math.max(1, right - left)}
                height={HEIGHT + STRIP}
              />
            );
          })}
          {shown.drawdown && (
            <polygon
              className={styles.drawdown}
              points={`${indexToX(range.start, WIDTH, range)},${HEIGHT} ${polyline(series.drawdown, range, ddY)} ${indexToX(range.end, WIDTH, range)},${HEIGHT}`}
            />
          )}
          {buyHoldOverlay && (
            <polyline
              className={styles.holdLine}
              points={polyline(series.buyHold, range, v =>
                valueToY(v, scale, HEIGHT)
              )}
              vectorEffect="non-scaling-stroke"
            />
          )}
          {shown.equity && (
            <polyline
              className={styles.equityLine}
              points={polyline(series.equity, range, v =>
                valueToY(v, scale, HEIGHT)
              )}
              vectorEffect="non-scaling-stroke"
            />
          )}
          {drag && drag.from !== drag.to && (
            <rect
              className={styles.selection}
              x={indexToX(Math.min(drag.from, drag.to), WIDTH, range)}
              y={0}
              width={Math.abs(
                indexToX(drag.to, WIDTH, range) -
                  indexToX(drag.from, WIDTH, range)
              )}
              height={HEIGHT + STRIP}
            />
          )}
          {hover !== null && (
            <line
              className={styles.cursor}
              x1={indexToX(hover, WIDTH, range)}
              x2={indexToX(hover, WIDTH, range)}
              y1={0}
              y2={HEIGHT + STRIP}
              vectorEffect="non-scaling-stroke"
            />
          )}
        </svg>
        <div className={styles.axis} aria-hidden="true">
          {scaleTicks(scale)
            .reverse()
            .map(tick => (
              <span key={tick}>{money(tick)}</span>
            ))}
        </div>
      </div>
      <div className={styles.dates} aria-hidden="true">
        <span>{dateText(series.times[range.start] ?? 0)}</span>
        <span>{dateText(series.times[range.end] ?? 0)}</span>
      </div>
      {hovered && (
        <div className={styles.tooltip} data-testid="equity-tooltip">
          <span>{dateText(hovered.time_ms)}</span>
          <span>
            {translate('Equity {{value}}', 'features-other', {
              value: money(series.equity[hover ?? 0] ?? Number.NaN),
            })}
          </span>
          <span>
            {translate('Buy & hold {{value}}', 'features-other', {
              value: money(series.buyHold[hover ?? 0] ?? Number.NaN),
            })}
          </span>
          <span>
            {translate('Drawdown {{value}}', 'features-other', {
              value: money(series.drawdown[hover ?? 0] ?? Number.NaN),
            })}
          </span>
          {closed.length > 0 && (
            <span>
              {translate('Closed:', 'features-other')}{' '}
              {closed
                .map(
                  trade =>
                    `#${trade.number} ${trade.long ? 'long' : 'short'} at ${dateText(hovered.time_ms)}: ${formatMoney(trade.profit, currency)}`
                )
                .join(', ')}
            </span>
          )}
        </div>
      )}
      {stats && (
        <div className={styles.rangeStats} data-testid="equity-range-stats">
          <span>
            {dateText(stats.fromMs)} – {dateText(stats.toMs)}
          </span>
          <span>
            {translate('P&L {{pnl}} ({{pct}})', 'features-other', {
              pnl: formatMoney(stats.pnl, currency),
              pct: formatPercent(stats.pnlPct),
            })}
          </span>
          <span>
            {translate('Max drawdown {{value}} ({{pct}})', 'features-other', {
              value: formatMoney(stats.maxDrawdown, currency),
              pct: formatPercent(stats.maxDrawdownPct),
            })}
          </span>
          <span>
            {translate('Trades closed {{count}}', 'features-other', {
              count: stats.trades,
            })}
          </span>
        </div>
      )}
    </div>
  );
}
