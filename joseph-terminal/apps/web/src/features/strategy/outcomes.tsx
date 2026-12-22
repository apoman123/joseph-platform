/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The Strategy Report's trade-outcome analytics, the
 * Joseph extension beyond TradingView: the closed trades' duration
 * histogram, the MAE/MFE scatter of every trade's worst open loss
 * against its best open gain, the time in market over the equity
 * curve, and the tiles of tail risk and drawdown pain — VaR, CVaR,
 * the recovery factor, the pain and the ulcer indexes.
 */

'use client';
import type {
  BacktestReport,
  BacktestRiskTail,
  BacktestTradeRow,
} from '@joseph/contracts';
import {translate} from '@joseph/i18n';
import type {ReactNode} from 'react';
import {
  dateTime,
  formatMoney,
  formatPercent,
  formatPlain,
} from './report-model';
import styles from './report.module.css';

/** Widest bucket count of the duration histogram. */
const MAX_BUCKETS = 24;

/** Scatter chart size in viewBox units. */
const SCATTER_WIDTH = 600;
const SCATTER_HEIGHT = 200;

/** Exposure chart size in viewBox units. */
const EXPOSURE_WIDTH = 600;
const EXPOSURE_HEIGHT = 120;

/** Props of the trade-outcomes panel. */
export interface OutcomesProps {
  /** The report the analytics and the charts read. */
  report: BacktestReport;
  /** Account currency code. */
  currency: string;
}

/**
 * Renders one tail-risk tile: the VaR and CVaR of a return population
 * at their confidence level, or a dash without one.
 * @param label Tile label.
 * @param tail The population, null without trades.
 * @return Tile.
 */
function tailTile(label: string, tail: BacktestRiskTail | null): ReactNode {
  return (
    <div
      className={styles.tile}
      title={translate("{{label}} of the run's returns", 'features-other', {
        label: translate(label, 'features-other'),
      })}
    >
      <span className="j-label">{translate(label, 'features-other')}</span>
      <strong className="j-tabular">
        {tail === null
          ? '—'
          : `${formatPercent(tail.var * 100)} / ${formatPercent(tail.cvar * 100)}`}
      </strong>
      <span className={styles.sub}>
        {translate('VaR / CVaR at {{confidence}}%', 'features-other', {
          confidence: tail?.confidence ?? '—',
        })}
      </span>
    </div>
  );
}

/**
 * Renders the trade-outcome analytics: the tiles, the closed trades'
 * duration histogram, the MAE/MFE scatter and the time in market. Null
 * analytics render the empty note.
 * @param props The report and the currency.
 * @return Element.
 */
export function OutcomesChart({report, currency}: OutcomesProps): ReactNode {
  const outcomes = report.outcomes;
  if (!outcomes) {
    return (
      <p className="j-muted" data-testid="outcomes-empty">
        {translate('Not enough data for trade outcomes.', 'features-other')}
      </p>
    );
  }
  const closed = report.trades.filter(row => !row.open);
  return (
    <div data-testid="outcomes">
      <div className={styles.headline} data-testid="outcomes-tiles">
        <div
          className={styles.tile}
          title={translate(
            'The share of bars closed with a position',
            'features-other'
          )}
        >
          <span className="j-label">
            {translate('Time in market', 'features-other')}
          </span>
          <strong className="j-tabular">
            {formatPercent(outcomes.time_in_market)}
          </strong>
        </div>
        {tailTile('Trades', outcomes.trade_returns)}
        {tailTile('Equity', outcomes.equity_returns)}
        <div
          className={styles.tile}
          title={translate(
            'Recovery factor: net profit over the max drawdown',
            'features-other'
          )}
        >
          <span className="j-label">
            {translate('Recovery factor', 'features-other')}
          </span>
          <strong className="j-tabular">
            {formatPlain(report.return_of_max_drawdown, 2)}
          </strong>
          <span className={styles.sub}>
            {translate('Net profit / max drawdown', 'features-other')}
          </span>
        </div>
        <div
          className={styles.tile}
          title={translate(
            "Pain index: the mean drawdown from the equity curve's running peak",
            'features-other'
          )}
        >
          <span className="j-label">
            {translate('Pain index', 'features-other')}
          </span>
          <strong className="j-tabular">
            {formatMoney(outcomes.pain_index, currency)}
          </strong>
          <span className={styles.sub}>
            {translate('Mean drawdown from peak', 'features-other')}
          </span>
        </div>
        <div
          className={styles.tile}
          title={translate(
            "Ulcer index: the root mean square of the equity curve's drawdown percentages",
            'features-other'
          )}
        >
          <span className="j-label">
            {translate('Ulcer index', 'features-other')}
          </span>
          <strong className="j-tabular">
            {formatPercent(outcomes.ulcer_index)}
          </strong>
          <span className={styles.sub}>
            {translate('RMS drawdown depth', 'features-other')}
          </span>
        </div>
      </div>
      <div className={styles.analysisGrid}>
        <DurationHistogram trades={closed} />
        <Scatter trades={closed} currency={currency} />
      </div>
      <Exposure report={report} />
    </div>
  );
}

/**
 * Renders the closed trades' duration histogram: one bar per duration
 * bucket, in bars. A muted note renders without closed trades.
 * @param props Closed trades.
 * @return Chart or note.
 */
function DurationHistogram({
  trades,
}: {
  trades: readonly BacktestTradeRow[];
}): ReactNode {
  const durations = trades.map(
    row => (row.exit_bar ?? row.entry_bar) - row.entry_bar
  );
  if (!durations.length) {
    return (
      <p className="j-muted" data-testid="outcomes-durations-empty">
        {translate('No closed trades to distribute.', 'features-other')}
      </p>
    );
  }
  const maxDuration = durations.reduce((max, d) => Math.max(max, d), 0);
  const width = Math.max(1, Math.ceil((maxDuration + 1) / MAX_BUCKETS));
  const buckets = Math.max(1, Math.ceil((maxDuration + 1) / width));
  const counts = Array.from({length: buckets}, () => 0);
  for (const d of durations) {
    const index = Math.min(Math.floor(d / width), buckets - 1);
    counts[index] = (counts[index] ?? 0) + 1;
  }
  const maxCount = counts.reduce((max, c) => Math.max(max, c), 1);
  const svgWidth = 600;
  const svgHeight = 140;
  const barWidth = svgWidth / buckets;
  return (
    <div className={styles.histogram} data-testid="outcomes-durations">
      <svg
        viewBox={`0 0 ${svgWidth} ${svgHeight}`}
        className={styles.histogramSvg}
        role="img"
        aria-label={translate('Trade duration distribution', 'features-other')}
        preserveAspectRatio="none"
      >
        {counts.map((count, i) => {
          const height = (count / maxCount) * svgHeight;
          return (
            <rect
              key={i}
              className={styles.durationBar}
              x={i * barWidth + 1}
              y={svgHeight - height}
              width={Math.max(1, barWidth - 2)}
              height={height}
            >
              <title>
                {count === 1
                  ? translate(
                      '{{from}}–{{to}} bars: {{count}} trade',
                      'features-other',
                      {
                        from: i * width,
                        to: (i + 1) * width - 1,
                        count,
                      }
                    )
                  : translate(
                      '{{from}}–{{to}} bars: {{count}} trades',
                      'features-other',
                      {
                        from: i * width,
                        to: (i + 1) * width - 1,
                        count,
                      }
                    )}
              </title>
            </rect>
          );
        })}
      </svg>
      <div className={styles.histogramAxis} aria-hidden="true">
        <span>{translate('0 bars', 'features-other')}</span>
        <span>
          {translate('{{count}} bars', 'features-other', {
            count: buckets * width,
          })}
        </span>
      </div>
      <span className={styles.sub}>
        {translate('Duration of the closed trades, in bars', 'features-other')}
      </span>
    </div>
  );
}

/**
 * Renders the MAE/MFE scatter: one dot per closed trade at its worst
 * open loss (MAE, left) against its best open gain (MFE, up), coloured
 * by outcome. A muted note renders without closed trades.
 * @param props Closed trades and the currency.
 * @return Chart or note.
 */
function Scatter({
  trades,
  currency,
}: {
  trades: readonly BacktestTradeRow[];
  currency: string;
}): ReactNode {
  if (!trades.length) {
    return (
      <p className="j-muted" data-testid="outcomes-scatter-empty">
        {translate('No closed trades to scatter.', 'features-other')}
      </p>
    );
  }
  // MAE is zero or less and MFE zero or more; the axes start at the
  // worst excursion and end at zero.
  const xMin = trades.reduce((min, row) => Math.min(min, row.drawdown_pct), 0);
  const yMax = trades.reduce((max, row) => Math.max(max, row.runup_pct), 0);
  const xSpan = Math.abs(xMin) || 1;
  const ySpan = yMax || 1;
  const xOf = (mae: number) => (1 + mae / xSpan) * SCATTER_WIDTH;
  const yOf = (mfe: number) => SCATTER_HEIGHT - (mfe / ySpan) * SCATTER_HEIGHT;
  return (
    <div data-testid="outcomes-scatter">
      <svg
        viewBox={`0 0 ${SCATTER_WIDTH} ${SCATTER_HEIGHT}`}
        className={styles.scatterSvg}
        role="img"
        aria-label={translate(
          'Maximum adverse and favourable excursion per trade',
          'features-other'
        )}
        preserveAspectRatio="none"
      >
        {trades.map(row => {
          // Exit efficiency: the share of the best open gain the trade
          // kept — its profit over the run-up's value.
          const mfeValue = row.qty * row.entry_price * (row.runup_pct / 100);
          const efficiency =
            mfeValue > 0 ? (row.profit / mfeValue) * 100 : null;
          return (
            <circle
              key={row.number}
              className={styles.scatterDot}
              cx={xOf(row.drawdown_pct)}
              cy={yOf(row.runup_pct)}
              r={3}
              fill={row.profit > 0 ? 'var(--bid)' : 'var(--ask)'}
            >
              <title>{`Trade ${row.number}: MAE ${formatPercent(
                row.drawdown_pct
              )}, MFE ${formatPercent(row.runup_pct)}, ${formatMoney(
                row.profit,
                currency
              )}${
                efficiency === null
                  ? ''
                  : `, exit efficiency ${formatPercent(efficiency)}`
              }`}</title>
            </circle>
          );
        })}
        <text className={styles.svgLabel} x={4} y={12}>
          MFE %
        </text>
        <text
          className={styles.svgLabel}
          x={SCATTER_WIDTH - 4}
          y={SCATTER_HEIGHT - 4}
          textAnchor="end"
        >
          MAE %
        </text>
      </svg>
      <span className={styles.sub}>
        {translate(
          'Worst open loss (MAE, left) against best open gain (MFE, up), by outcome',
          'features-other'
        )}
      </span>
    </div>
  );
}

/**
 * Renders the time in market over the equity curve: one band per bar's
 * close position, long above the zero line and short below.
 * @param props The report.
 * @return Chart.
 */
function Exposure({report}: {report: BacktestReport}): ReactNode {
  const points = report.equity;
  const maxAbs = points.reduce(
    (max, point) => Math.max(max, Math.abs(point.position)),
    0
  );
  const scale = maxAbs || 1;
  const mid = EXPOSURE_HEIGHT / 2;
  const barWidth = points.length
    ? EXPOSURE_WIDTH / points.length
    : EXPOSURE_WIDTH;
  return (
    <div data-testid="outcomes-exposure">
      <svg
        viewBox={`0 0 ${EXPOSURE_WIDTH} ${EXPOSURE_HEIGHT}`}
        className={styles.exposureSvg}
        role="img"
        aria-label={translate('Position at each bar close', 'features-other')}
        preserveAspectRatio="none"
      >
        {points.map((point, i) => {
          const height = (Math.abs(point.position) / scale) * mid;
          const long = point.position > 0;
          return (
            <rect
              key={i}
              className={long ? styles.exposureLong : styles.exposureShort}
              x={i * barWidth}
              y={long ? mid - height : mid}
              width={Math.max(0.5, barWidth)}
              height={height}
            >
              <title>
                {translate(
                  '{{time}}: {{contracts}} contracts',
                  'features-other',
                  {
                    time: dateTime(point.time_ms),
                    contracts: formatPlain(point.position, 2),
                  }
                )}
              </title>
            </rect>
          );
        })}
        <line
          x1={0}
          x2={EXPOSURE_WIDTH}
          y1={mid}
          y2={mid}
          className={styles.cursor}
          vectorEffect="non-scaling-stroke"
        />
      </svg>
      <span className={styles.sub}>
        {translate(
          'Position at each bar close: long above, short below the zero line',
          'features-other'
        )}
      </span>
    </div>
  );
}
