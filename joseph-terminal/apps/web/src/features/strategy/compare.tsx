/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Side-by-side comparison of stored backtest runs: the
 * parameter diff (inputs and run settings), the metrics table and the
 * equity overlay of every compared run on one chart.
 */

import {
  isStrategyReport,
  type BacktestRun,
  type StrategyScript,
} from '@joseph/contracts';
import {formatFixed} from '@joseph/chart-trading';
import {translate} from '@joseph/i18n';
import type {ReactNode} from 'react';
import styles from './strategy.module.css';

/** Stroke colors of the compared runs, in comparison order. */
export const RUN_COLORS = [
  'var(--info)',
  'var(--bid)',
  'var(--sodium)',
  'var(--course)',
];

/** Most runs the comparison tiles. */
export const MAX_COMPARE = 4;

/** Run settings the parameter table shows beside the inputs. */
const SETTINGS = [
  ['initial_equity', 'Initial equity'],
  ['commission_bps', 'Commission (bps)'],
  ['slippage_bps', 'Slippage (bps)'],
  ['limit', 'Bars'],
] as const;

/** Width of the equity overlay's viewBox. */
const WIDTH = 640;

/** Height of the equity overlay's viewBox. */
const HEIGHT = 200;

/**
 * Names a stored run for a comparison column: its script's title and the
 * run's day.
 * @param run Stored run.
 * @param scripts Known strategies, for the title.
 * @return Column label.
 */
export function runLabel(
  run: BacktestRun,
  scripts: readonly StrategyScript[]
): string {
  const title =
    scripts.find(row => row.script_id === run.script_id)?.title ??
    run.script_id;
  const day = new Date(run.created_at_ms).toISOString().slice(0, 10);
  return `${title} · ${day}`;
}

/**
 * Collects the union of the compared runs' input keys, sorted.
 * @param runs Compared runs.
 * @return Input names.
 */
function inputKeys(runs: BacktestRun[]): string[] {
  const keys = new Set<string>();
  for (const run of runs) {
    for (const key of Object.keys(run.inputs ?? {})) {
      keys.add(key);
    }
  }
  return [...keys].sort();
}

/**
 * Collects the union of the compared runs' Summary metric keys, sorted.
 * @param runs Compared runs.
 * @return Metric names.
 */
function metricKeys(runs: BacktestRun[]): string[] {
  const keys = new Set<string>();
  for (const run of runs) {
    for (const key of Object.keys(run.summary ?? {})) {
      keys.add(key);
    }
  }
  return [...keys].sort();
}

/**
 * Renders one parameter row: the label, then every run's value with the
 * cells that differ from the first run marked.
 * @param props Label and per-run values.
 * @return Row element.
 */
function ParameterRow({
  label,
  values,
}: {
  label: string;
  values: Array<string | null>;
}): ReactNode {
  const first = values[0];
  return (
    <tr>
      <th scope="row">{label}</th>
      {values.map((value, index) => (
        <td
          key={index}
          className={
            value !== null && value !== first ? styles.compareDiff : undefined
          }
        >
          {value ?? '—'}
        </td>
      ))}
    </tr>
  );
}

/**
 * Shows a run's equity points, or none.
 * @param run Stored run.
 * @return The equity points, oldest first.
 */
function equityOf(run: BacktestRun) {
  const report = isStrategyReport(run.report) ? run.report.report : null;
  return report?.equity ?? [];
}

/**
 * Renders the equity overlay: every compared run's equity on one shared
 * time and value scale, with a swatch legend.
 * @param props Compared runs and script titles.
 * @return Element.
 */
function EquityOverlay({
  runs,
  scripts,
}: {
  runs: BacktestRun[];
  scripts: readonly StrategyScript[];
}): ReactNode {
  const series = runs.map(run => ({
    label: runLabel(run, scripts),
    points: equityOf(run),
  }));
  const times = series.flatMap(entry => entry.points.map(p => p.time_ms));
  const values = series.flatMap(entry => entry.points.map(p => p.equity));
  if (!times.length) {
    return (
      <p className="j-muted" data-testid="compare-equity-empty">
        {translate(
          'None of the compared runs stored an equity curve.',
          'features-other'
        )}
      </p>
    );
  }
  let tMin = times[0] as number;
  let tMax = times[0] as number;
  let vMin = values[0] as number;
  let vMax = values[0] as number;
  for (const time of times) {
    tMin = Math.min(tMin, time);
    tMax = Math.max(tMax, time);
  }
  for (const value of values) {
    vMin = Math.min(vMin, value);
    vMax = Math.max(vMax, value);
  }
  const tSpan = tMax - tMin || 1;
  const vSpan = vMax - vMin || 1;
  const x = (time: number) => 8 + ((time - tMin) / tSpan) * (WIDTH - 16);
  const y = (value: number) =>
    HEIGHT - 8 - ((value - vMin) / vSpan) * (HEIGHT - 16);
  const line = (points: Array<{time_ms: number; equity: number}>) =>
    points.map(p => `${x(p.time_ms)},${y(p.equity)}`).join(' ');
  const grid = [0, 0.5, 1].map(fraction => vMin + fraction * vSpan);
  return (
    <div data-testid="compare-equity">
      <svg
        viewBox={`0 0 ${WIDTH} ${HEIGHT}`}
        className={styles.compareSvg}
        role="img"
        aria-label={translate(
          'Equity overlay of the compared runs',
          'features-other'
        )}
        preserveAspectRatio="none"
      >
        {grid.map((value, index) => (
          <g key={index}>
            <line
              x1={8}
              x2={WIDTH - 8}
              y1={y(value)}
              y2={y(value)}
              stroke="var(--chart-grid)"
              strokeDasharray="2 3"
            />
            <text x={10} y={y(value) - 3} className={styles.compareAxis}>
              {formatFixed(String(value), 0)}
            </text>
          </g>
        ))}
        {series.map((entry, index) => (
          <polyline
            key={index}
            points={line(entry.points)}
            fill="none"
            stroke={RUN_COLORS[index % RUN_COLORS.length]}
            strokeWidth={1.5}
          />
        ))}
      </svg>
      <div className={styles.compareLegend}>
        {series.map((entry, index) => (
          <span key={index} className={styles.compareSwatchLegend}>
            <span
              className={styles.compareSwatch}
              style={{background: RUN_COLORS[index % RUN_COLORS.length]}}
              aria-hidden="true"
            />
            {entry.label}
          </span>
        ))}
      </div>
    </div>
  );
}

/** Props of the comparison view. */
interface ComparisonProps {
  /** Compared runs, in selection order. */
  runs: BacktestRun[];
  /** Known strategies, for the column titles. */
  scripts: readonly StrategyScript[];
  /** Closes the comparison. */
  onClose: () => void;
}

/**
 * Renders the side-by-side comparison of stored runs.
 * @param props Runs, script titles and the close handler.
 * @return Element.
 */
export function ComparisonView({
  runs,
  scripts,
  onClose,
}: ComparisonProps): ReactNode {
  const inputs = inputKeys(runs);
  const metrics = metricKeys(runs);
  const labels = runs.map(run => runLabel(run, scripts));
  return (
    <div className={styles.section} data-testid="run-comparison">
      <div className={styles.compareHead}>
        <h3 className="j-label">
          {translate('Comparing {{count}} runs', 'features-other', {
            count: runs.length,
          })}
        </h3>
        <button
          type="button"
          className="j-btn j-btn--sm"
          onClick={onClose}
          data-testid="compare-close"
        >
          {translate('Close comparison', 'features-other')}
        </button>
      </div>
      <table
        className="j-table"
        aria-label={translate('Parameter diff', 'features-other')}
      >
        <thead>
          <tr>
            <th scope="col">{translate('Parameter', 'features-other')}</th>
            {labels.map((label, index) => (
              <th key={index} scope="col">
                {label}
              </th>
            ))}
          </tr>
        </thead>
        <tbody>
          {inputs.map(key => (
            <ParameterRow
              key={key}
              label={key}
              values={runs.map(run => {
                const value = run.inputs?.[key];
                return value === undefined ? null : String(value);
              })}
            />
          ))}
          {SETTINGS.map(([key, label]) => (
            <ParameterRow
              key={key}
              label={translate(label, 'features-other')}
              values={runs.map(run => {
                const value = run.settings?.[key];
                return value === undefined ? null : String(value);
              })}
            />
          ))}
        </tbody>
      </table>
      <table
        className="j-table"
        aria-label={translate('Metrics comparison', 'features-other')}
      >
        <thead>
          <tr>
            <th scope="col">{translate('Metric', 'features-other')}</th>
            {labels.map((label, index) => (
              <th key={index} scope="col">
                {label}
              </th>
            ))}
          </tr>
        </thead>
        <tbody>
          {metrics.map(key => (
            <tr key={key}>
              <th scope="row">{key}</th>
              {runs.map((run, index) => {
                const value = run.summary?.[key];
                return (
                  <td key={index}>
                    {value === undefined ? '—' : formatFixed(String(value), 2)}
                  </td>
                );
              })}
            </tr>
          ))}
        </tbody>
      </table>
      <EquityOverlay runs={runs} scripts={scripts} />
    </div>
  );
}
