/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Parameter sweep of the strategy panel: runs the selected
 * strategy once per grid point through the engine's batch endpoint (one
 * fetch of the candles, many studies — D7 of the backtest plan) and shows
 * a heatmap of net profit, Sharpe or max drawdown per parameter pair.
 */

import {useMemo, useState, type ReactNode} from 'react';
import {formatFixed} from '@joseph/chart-trading';
import type {
  ScriptBatchRun,
  StrategyScript,
  Timeframe,
} from '@joseph/contracts';
import {type WebFeatureContext} from '../../shell/react-bindings';
import {Notice} from '../trading/ui/primitives';
import type {StrategyController} from './strategy-store';
import styles from './strategy.module.css';

/** The metrics a sweep heatmap can show, by the engine's metric key. */
const METRICS = [
  ['net_profit', 'Net profit'],
  ['sharpe', 'Sharpe ratio'],
  ['max_drawdown_pct', 'Max drawdown'],
] as const;

/** One of the heatmap's metrics. */
type SweepMetric = (typeof METRICS)[number][0];

/** The most studies one sweep batch may hold (the engine's batch cap). */
const MAX_STUDIES = 16;

/** Props of the sweep section. */
export interface SweepSectionProps {
  /** Feature context with the studies client. */
  ctx: WebFeatureContext;
  /** Panel controller, for the run's bars, inputs and properties. */
  controller: StrategyController;
  /** The selected strategy, whose inputs form the sweep axes. */
  script: StrategyScript;
  /** Sweep target instrument. */
  instrumentId: string;
  /** Sweep target timeframe. */
  tf: Timeframe;
  /** Why the strategy cannot run here, or null when it can. */
  refusal: string | null;
}

/** One grid cell's metrics, by the engine's metric key. */
type SweepCellValues = Record<SweepMetric, number | null>;

/** One completed sweep: its axes, values and the metrics of each cell. */
interface SweepResult {
  /** First axis input name. */
  axisA: string;
  /** Second axis input name, null for a one-axis sweep. */
  axisB: string | null;
  /** First axis values, in the order typed. */
  aValues: unknown[];
  /** Second axis values, in the order typed. */
  bValues: unknown[];
  /** Metrics per cell, keyed by `cellKey`; null where a study failed. */
  cells: Map<string, SweepCellValues>;
  /** One line per failed study, in request order. */
  errors: string[];
}

/**
 * Parses one axis of comma-separated sweep values: finite numbers, the
 * booleans `true` and `false`, and everything else as a string.
 * @param text The typed values.
 * @return The values, in the order typed; empty tokens are dropped.
 */
function parseValues(text: string): unknown[] {
  return text
    .split(',')
    .map(token => token.trim())
    .filter(token => token !== '')
    .map(token => {
      const number = Number(token);
      if (Number.isFinite(number)) return number;
      if (token === 'true') return true;
      if (token === 'false') return false;
      return token;
    });
}

/**
 * Returns the map key of one grid cell.
 * @param a First axis value.
 * @param b Second axis value, null for a one-axis sweep.
 * @return The key.
 */
function cellKey(a: unknown, b: unknown): string {
  return `${JSON.stringify(a)}|${JSON.stringify(b)}`;
}

/**
 * Returns the cell of a study that failed: no metric has a value.
 * @return All-null cell values.
 */
function emptyCell(): SweepCellValues {
  return {net_profit: null, sharpe: null, max_drawdown_pct: null};
}

/**
 * Returns the cell's metrics from a run's metric map, one entry per
 * heatmap metric; a missing or non-finite value is null.
 * @param metrics The run's metrics, or undefined.
 * @return The cell values.
 */
function readCell(
  metrics: Record<string, number | undefined> | undefined
): SweepCellValues {
  const read = (key: SweepMetric): number | null => {
    const value = metrics?.[key];
    return typeof value === 'number' && Number.isFinite(value) ? value : null;
  };
  return {
    net_profit: read('net_profit'),
    sharpe: read('sharpe'),
    max_drawdown_pct: read('max_drawdown_pct'),
  };
}

/**
 * Returns the inline background of one heatmap cell: the loss token
 * (--ask) for a negative value, a drawdown or a missing metric, the
 * profit token (--bid) otherwise, mixed by the cell's share of the
 * largest absolute value.
 * @param value The cell's metric, null when the study failed.
 * @param max Largest absolute metric of the sweep.
 * @param metric The shown metric.
 * @return CSS background, or undefined for an empty cell.
 */
function cellColor(
  value: number | null,
  max: number,
  metric: SweepMetric
): string | undefined {
  if (value === null || max <= 0) return undefined;
  const share = Math.max(14, Math.round((Math.abs(value) / max) * 100));
  const token =
    metric === 'max_drawdown_pct' || value < 0 ? 'var(--ask)' : 'var(--bid)';
  return `color-mix(in srgb, ${token} ${share}%, transparent)`;
}

/**
 * Formats one metric value the way the heatmap shows it.
 * @param value The metric, null when the study failed.
 * @param metric The shown metric.
 * @return Text, or an em dash without a value.
 */
function formatMetric(value: number | null, metric: SweepMetric): string {
  if (value === null) return '—';
  return metric === 'max_drawdown_pct'
    ? `${formatFixed(String(value), 1)}%`
    : formatFixed(String(value), 2);
}

/**
 * Renders the parameter sweep controls and heatmap.
 * @param props Context, controller, script, target and run refusal.
 * @return Element.
 */
export function SweepSection({
  ctx,
  controller,
  script,
  instrumentId,
  tf,
  refusal,
}: SweepSectionProps): ReactNode {
  const names = useMemo(
    () =>
      Object.keys(script.inputs).filter(
        name => script.inputs[name] !== undefined
      ),
    [script.inputs]
  );
  const [axisA, setAxisA] = useState('');
  const [axisB, setAxisB] = useState('');
  const [valuesA, setValuesA] = useState('');
  const [valuesB, setValuesB] = useState('');
  const [keep, setKeep] = useState(false);
  const [metric, setMetric] = useState<SweepMetric>('net_profit');
  const [running, setRunning] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [sweep, setSweep] = useState<SweepResult | null>(null);
  const nameA = names.includes(axisA) ? axisA : (names[0] ?? '');
  const nameB = axisB !== '' && axisB !== nameA ? axisB : '';
  const aValues = parseValues(valuesA);
  const bValues = parseValues(valuesB);

  if (!names.length) {
    return (
      <p className="j-muted" data-testid="sweep-empty">
        This strategy declares no inputs, so it has nothing to sweep.
      </p>
    );
  }

  const runSweep = async () => {
    setError(null);
    if (!aValues.length) {
      setError('Enter the first axis values, comma separated.');
      return;
    }
    if (nameB && !bValues.length) {
      setError('Enter the second axis values, comma separated.');
      return;
    }
    const combos: Array<[unknown, unknown]> = nameB
      ? aValues.flatMap(a => bValues.map(b => [a, b] as [unknown, unknown]))
      : aValues.map(a => [a, null] as [unknown, unknown]);
    if (combos.length > MAX_STUDIES) {
      setError(
        `One sweep runs at most ${MAX_STUDIES} studies; this grid has ${combos.length}.`
      );
      return;
    }
    setRunning(true);
    try {
      const current = controller.state.get();
      const batch = await ctx.clients.studies.runBatch({
        instrument_id: instrumentId,
        tf,
        limit: current.bars,
        initial_equity: current.properties.initialEquity,
        commission_bps: current.properties.commissionBps,
        slippage_bps: current.properties.slippageBps,
        ...(keep ? {persist: true} : {}),
        // The grid holds at most MAX_STUDIES studies, the contract's bound.
        runs: combos.map(([a, b]) => ({
          script_id: script.script_id,
          version: script.version || undefined,
          inputs: {
            ...current.inputs,
            [nameA]: a,
            ...(nameB && b !== null ? {[nameB]: b} : {}),
          },
        })) as unknown as ScriptBatchRun['runs'],
      });
      const cells = new Map<string, SweepCellValues>();
      const errors: string[] = [];
      batch.results.forEach((entry, index) => {
        const [a, b] = combos[index] ?? [null, null];
        const key = cellKey(a, b);
        if (entry.error) {
          cells.set(key, emptyCell());
          errors.push(
            `${nameA}=${String(a)}${nameB ? `, ${nameB}=${String(b)}` : ''}: ${entry.error}`
          );
          return;
        }
        cells.set(key, readCell(entry.result?.metrics));
      });
      setSweep({
        axisA: nameA,
        axisB: nameB || null,
        aValues,
        bValues,
        cells,
        errors,
      });
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setRunning(false);
    }
  };

  const columns: unknown[] = sweep && sweep.axisB ? sweep.bValues : [null];
  let max = 0;
  if (sweep) {
    for (const a of sweep.aValues) {
      for (const b of columns) {
        max = Math.max(
          max,
          Math.abs(sweep.cells.get(cellKey(a, b))?.[metric] ?? 0)
        );
      }
    }
  }
  const metricLabel = METRICS.find(([key]) => key === metric)?.[1] ?? metric;

  return (
    <fieldset className={styles.section} data-testid="sweep">
      <legend className="j-label">Parameter sweep</legend>
      <p className="j-muted">
        Runs this strategy once per grid point through a single batch fetch of
        the same candles — at most {MAX_STUDIES} studies per sweep.
      </p>
      <div className={styles.row2}>
        <label className="j-field">
          <span className="j-label">First axis</span>
          <select
            className="j-select"
            aria-label="Sweep first axis"
            value={nameA}
            onChange={e => {
              setAxisA(e.target.value);
              setSweep(null);
            }}
          >
            {names.map(name => (
              <option key={name} value={name}>
                {name}
              </option>
            ))}
          </select>
        </label>
        <label className="j-field">
          <span className="j-label">Values</span>
          <input
            className="j-input"
            aria-label="First axis values"
            value={valuesA}
            onChange={e => void setValuesA(e.target.value)}
            placeholder="e.g. 5, 10, 20"
          />
        </label>
      </div>
      <div className={styles.row2}>
        <label className="j-field">
          <span className="j-label">Second axis</span>
          <select
            className="j-select"
            aria-label="Sweep second axis"
            value={nameB}
            onChange={e => {
              setAxisB(e.target.value);
              setSweep(null);
            }}
          >
            <option value="">None</option>
            {names
              .filter(name => name !== nameA)
              .map(name => (
                <option key={name} value={name}>
                  {name}
                </option>
              ))}
          </select>
        </label>
        <label className="j-field">
          <span className="j-label">Values</span>
          <input
            className="j-input"
            aria-label="Second axis values"
            value={valuesB}
            onChange={e => void setValuesB(e.target.value)}
            disabled={!nameB}
            placeholder="e.g. 50, 100"
          />
        </label>
      </div>
      <div className={styles.actions}>
        <button
          type="button"
          className="j-btn j-btn--primary j-btn--sm"
          disabled={running || refusal !== null}
          onClick={() => void runSweep()}
        >
          {running ? 'Sweeping…' : 'Run sweep'}
        </button>
        <label className="j-check">
          <input
            type="checkbox"
            checked={keep}
            onChange={e => void setKeep(e.target.checked)}
          />
          Keep runs in history
        </label>
      </div>
      {error && <Notice tone="danger">{error}</Notice>}
      {sweep && (
        <div data-testid="sweep-heatmap">
          <label className="j-field">
            <span className="j-label">Metric</span>
            <select
              className="j-select"
              aria-label="Sweep metric"
              value={metric}
              onChange={e => void setMetric(e.target.value as SweepMetric)}
            >
              {METRICS.map(([key, label]) => (
                <option key={key} value={key}>
                  {label}
                </option>
              ))}
            </select>
          </label>
          {sweep.errors.length > 0 && (
            <Notice tone="warning">
              {sweep.errors.length} of{' '}
              {sweep.aValues.length * (sweep.axisB ? sweep.bValues.length : 1)}{' '}
              studies failed: {sweep.errors[0]}
              {sweep.errors.length > 1
                ? ` (+${sweep.errors.length - 1} more)`
                : ''}
            </Notice>
          )}
          <table className={styles.sweepHeat}>
            <thead>
              <tr>
                <th scope="col">{sweep.axisB ? `${sweep.axisB} →` : ''}</th>
                {(sweep.axisB ? sweep.bValues : sweep.aValues).map(value => (
                  <th key={String(value)} scope="col">
                    {String(value)}
                  </th>
                ))}
              </tr>
            </thead>
            <tbody>
              {(sweep.axisB ? sweep.aValues : [null]).map((row, rowIndex) => (
                <tr key={rowIndex}>
                  <th scope="row">{sweep.axisB ? String(row) : sweep.axisA}</th>
                  {(sweep.axisB ? sweep.bValues : sweep.aValues).map(column => {
                    const a = sweep.axisB ? row : column;
                    const b = sweep.axisB ? column : null;
                    const value =
                      sweep.cells.get(cellKey(a, b))?.[metric] ?? null;
                    const when = `${sweep.axisA}=${String(a)}${
                      sweep.axisB && b !== null
                        ? `, ${sweep.axisB}=${String(b)}`
                        : ''
                    }`;
                    return (
                      <td
                        key={String(b ?? a)}
                        className="j-num"
                        style={{background: cellColor(value, max, metric)}}
                        title={
                          value === null
                            ? `${when}: no value`
                            : `${when}: ${metricLabel} ${formatMetric(value, metric)}`
                        }
                      >
                        {formatMetric(value, metric)}
                      </td>
                    );
                  })}
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}
    </fieldset>
  );
}
