/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The Strategy panel's History tab: the tenant's stored
 * backtest runs, opening one in the Strategy Report, deleting one, and
 * selecting up to four for a side-by-side comparison — plus the stored
 * multi-runs, each deep-linking its aggregate report into the Multi
 * Report bottom panel.
 */

import type {
  BacktestRun,
  BacktestRunItem,
  MultiRunItem,
  StrategyScript,
} from '@joseph/contracts';
import {formatFixed, formatUtcDateTime} from '@joseph/chart-trading';
import {translate} from '@joseph/i18n';
import {useCallback, useEffect, useState, type ReactNode} from 'react';
import {EmptyState, Notice} from '../trading/ui/primitives';
import {errorMessage} from '../trading/ui/hooks';
import type {WebFeatureContext} from '../../shell/react-bindings';
import {ComparisonView, MAX_COMPARE} from './compare';
import type {StrategyController} from './strategy-store';
import styles from './strategy.module.css';

/** Summary metrics the history table shows. */
const SUMMARY = [
  ['net_profit', 'Net profit', 2],
  ['return_pct', 'Return %', 2],
  ['trade_count', 'Trades', 0],
] as const;

/** Props of the History tab. */
interface HistoryTabProps {
  /** Feature context with the strategy client. */
  ctx: WebFeatureContext;
  /** Panel controller; opening a run reaches the report through it. */
  controller: StrategyController;
  /** Known strategies, for the run titles. */
  scripts: readonly StrategyScript[];
}

/**
 * Renders the History tab.
 * @param props Context, controller and script titles.
 * @return Element.
 */
export function HistoryTab({
  ctx,
  controller,
  scripts,
}: HistoryTabProps): ReactNode {
  const [runs, setRuns] = useState<BacktestRunItem[]>([]);
  const [loaded, setLoaded] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [compareIds, setCompareIds] = useState<string[]>([]);
  const [compare, setCompare] = useState<BacktestRun[] | null>(null);
  const [compareBusy, setCompareBusy] = useState(false);
  const [multiRuns, setMultiRuns] = useState<MultiRunItem[]>([]);
  const [multiLoaded, setMultiLoaded] = useState(false);
  const [multiBusy, setMultiBusy] = useState(false);
  const [multiError, setMultiError] = useState<string | null>(null);

  const load = useCallback(async () => {
    setBusy(true);
    setError(null);
    try {
      const list = await ctx.clients.strategy.listBacktestRuns();
      setRuns(list.runs);
    } catch (err) {
      setError(errorMessage(err));
    } finally {
      setBusy(false);
      setLoaded(true);
    }
  }, [ctx]);

  useEffect(() => {
    void load();
  }, [load]);

  /**
   * Deletes one stored run and refreshes the list.
   * @param runId Run id.
   */
  const remove = async (runId: string) => {
    setBusy(true);
    setError(null);
    try {
      await ctx.clients.strategy.deleteBacktestRun(runId);
      if (controller.state.get().saved?.run_id === runId) {
        controller.closeSaved();
      }
      setCompareIds(ids => ids.filter(id => id !== runId));
      setCompare(current =>
        current ? current.filter(run => run.run_id !== runId) : current
      );
      await load();
    } catch (err) {
      setError(errorMessage(err));
      setBusy(false);
    }
  };

  /**
   * Adds or removes a run from the comparison selection.
   * @param runId Run id.
   */
  const toggleCompare = (runId: string) => {
    setCompareIds(ids =>
      ids.includes(runId)
        ? ids.filter(id => id !== runId)
        : ids.length >= MAX_COMPARE
          ? ids
          : [...ids, runId]
    );
  };

  /**
   * Fetches the selected runs and opens the comparison.
   */
  const runCompare = async () => {
    setCompareBusy(true);
    setError(null);
    try {
      const fetched = await Promise.all(
        compareIds.map(id => ctx.clients.strategy.getBacktestRun(id))
      );
      setCompare(fetched);
    } catch (err) {
      setError(errorMessage(err));
    } finally {
      setCompareBusy(false);
    }
  };

  const loadMulti = useCallback(async () => {
    setMultiBusy(true);
    setMultiError(null);
    try {
      const list = await ctx.clients.multi.listMultiRuns();
      setMultiRuns(list.runs);
    } catch (err) {
      setMultiError(errorMessage(err));
    } finally {
      setMultiBusy(false);
      setMultiLoaded(true);
    }
  }, [ctx]);

  useEffect(() => {
    void loadMulti();
  }, [loadMulti]);

  const titleOf = (scriptId: string) =>
    scripts.find(row => row.script_id === scriptId)?.title ?? scriptId;

  return (
    <div data-testid="history-tab">
      <div className={styles.historyActions}>
        <button
          type="button"
          className="j-btn j-btn--sm"
          disabled={busy || compareBusy || compareIds.length < 2}
          onClick={() => void runCompare()}
          data-testid="history-compare"
        >
          {translate('Compare', 'features-other')}
          {compareIds.length ? ` (${compareIds.length})` : ''}
        </button>
        <span className="j-muted">
          {translate(
            'Select up to {{max}} runs to compare side by side.',
            'features-other',
            {max: MAX_COMPARE}
          )}
        </span>
      </div>
      {error && <Notice tone="danger">{error}</Notice>}
      {busy && !runs.length ? (
        <p className="j-muted">
          {translate('Loading stored runs…', 'features-other')}
        </p>
      ) : loaded && !runs.length ? (
        <EmptyState title={translate('No stored runs', 'features-other')}>
          {translate(
            'Runs kept with Keep runs in history on the Backtest tab (single runs and parameter sweeps) land here.',
            'features-other'
          )}
        </EmptyState>
      ) : (
        <table
          className="j-table"
          aria-label={translate('Stored backtest runs', 'features-other')}
        >
          <thead>
            <tr>
              <th
                scope="col"
                aria-label={translate('Compare', 'features-other')}
              />
              <th scope="col">{translate('Created', 'features-other')}</th>
              <th scope="col">{translate('Script', 'features-other')}</th>
              <th scope="col">{translate('Instrument', 'features-other')}</th>
              <th scope="col">{translate('TF', 'features-other')}</th>
              {SUMMARY.map(([, label]) => (
                <th key={label} scope="col">
                  {translate(label, 'features-other')}
                </th>
              ))}
              <th
                scope="col"
                aria-label={translate('Actions', 'features-other')}
              />
            </tr>
          </thead>
          <tbody>
            {runs.map(run => (
              <tr key={run.run_id} data-testid={`history-run-${run.run_id}`}>
                <td>
                  <input
                    type="checkbox"
                    aria-label={translate(
                      'Compare {{script}}',
                      'features-other',
                      {
                        script: titleOf(run.script_id),
                      }
                    )}
                    checked={compareIds.includes(run.run_id)}
                    disabled={
                      !compareIds.includes(run.run_id) &&
                      compareIds.length >= MAX_COMPARE
                    }
                    onChange={() => void toggleCompare(run.run_id)}
                  />
                </td>
                <td className="j-tabular">
                  {formatUtcDateTime(run.created_at_ms)}
                </td>
                <td>{titleOf(run.script_id)}</td>
                <td>{run.instrument_id}</td>
                <td>{run.timeframe}</td>
                {SUMMARY.map(([key, , digits]) => {
                  const value = run.summary?.[key];
                  return (
                    <td key={key} className="j-tabular">
                      {value === undefined
                        ? '—'
                        : formatFixed(String(value), digits)}
                    </td>
                  );
                })}
                <td>
                  <button
                    type="button"
                    className="j-btn j-btn--sm"
                    onClick={() => void controller.openSaved(run.run_id)}
                  >
                    {translate('Open report', 'features-other')}
                  </button>{' '}
                  <button
                    type="button"
                    className="j-btn j-btn--sm"
                    disabled={busy}
                    onClick={() => void remove(run.run_id)}
                  >
                    {translate('Delete', 'features-other')}
                  </button>
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      )}
      <section
        aria-label={translate('Multi runs', 'features-other')}
        className={styles.historyMulti}
        data-testid="multi-runs"
      >
        <div className={styles.historyMultiHead}>
          <h3>{translate('Multi runs', 'features-other')}</h3>
          {multiLoaded && multiRuns.length > 0 && (
            <span className="j-muted">
              {translate('{{count}} stored', 'features-other', {
                count: multiRuns.length,
              })}
            </span>
          )}
        </div>
        {multiError !== null && <Notice tone="danger">{multiError}</Notice>}
        {multiBusy && !multiLoaded ? (
          <p className="j-muted">
            {translate('Loading multi-runs…', 'features-other')}
          </p>
        ) : multiLoaded && multiRuns.length === 0 ? (
          <EmptyState title={translate('No multi-runs', 'features-other')}>
            {translate(
              'Multi-instrument backtests you launch land here.',
              'features-other'
            )}
          </EmptyState>
        ) : (
          multiRuns.length > 0 && (
            <div className={styles.historyTableScroll}>
              <table
                className="j-table"
                aria-label={translate('Multi backtest runs', 'features-other')}
              >
                <thead>
                  <tr>
                    <th scope="col">
                      {translate('Created', 'features-other')}
                    </th>
                    <th scope="col">{translate('Script', 'features-other')}</th>
                    <th scope="col">
                      {translate('Instruments', 'features-other')}
                    </th>
                    <th scope="col">{translate('Status', 'features-other')}</th>
                    <th
                      scope="col"
                      aria-label={translate('Actions', 'features-other')}
                    />
                  </tr>
                </thead>
                <tbody>
                  {multiRuns.map(run => (
                    <tr
                      key={run.run_id}
                      data-testid={`multi-run-row-${run.run_id}`}
                    >
                      <td className="j-tabular">
                        {formatUtcDateTime(run.created_at_ms)}
                      </td>
                      <td>{run.script_id}</td>
                      <td className="j-tabular">
                        {run.completed}/{run.instruments}
                        {run.failed > 0
                          ? translate(' ({{count}} failed)', 'features-other', {
                              count: run.failed,
                            })
                          : ''}
                      </td>
                      <td>{run.status}</td>
                      <td>
                        <button
                          type="button"
                          className="j-btn j-btn--sm"
                          data-testid={`multi-run-open-${run.run_id}`}
                          onClick={() =>
                            void ctx.events.emit('multi-backtest.openReport', {
                              runId: run.run_id,
                            })
                          }
                        >
                          {translate('Open report', 'features-other')}
                        </button>
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          )
        )}
      </section>
      {compare && compare.length >= 2 && (
        <ComparisonView
          runs={compare}
          scripts={scripts}
          onClose={() => void setCompare(null)}
        />
      )}
    </div>
  );
}
