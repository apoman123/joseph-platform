/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The multi-run history list of the side panel: the
 * tenant's stored multi-runs newest first with their status and outcome
 * counts, each row deep-linking its aggregate report into the Multi
 * Report bottom panel or deleting the run.
 */

'use client';
import {formatUtcDateTime} from '@joseph/chart-trading';
import type {MultiRunItem} from '@joseph/contracts';
import {translate} from '@joseph/i18n';
import {useCallback, useEffect, useState, type ReactNode} from 'react';
import type {WebFeatureContext} from '../../shell/react-bindings';
import {errorMessage} from '../trading/ui/hooks';
import {EmptyState, Notice} from '../trading/ui/primitives';
import styles from './multi.module.css';

/** Props of the multi-run history list. */
export interface MultiHistoryListProps {
  /** Feature context; its multi client answers the list. */
  ctx: WebFeatureContext;
}

/**
 * Renders the stored multi-runs, newest first, with their Open report
 * and Delete actions.
 * @param props Feature context.
 * @return Element.
 */
export function MultiHistoryList({ctx}: MultiHistoryListProps): ReactNode {
  const [runs, setRuns] = useState<MultiRunItem[]>([]);
  const [loaded, setLoaded] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const load = useCallback(async () => {
    setBusy(true);
    setError(null);
    try {
      const list = await ctx.clients.multi.listMultiRuns();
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
   * Deletes one multi-run and refreshes the list.
   * @param runId Multi-run id.
   */
  const remove = async (runId: string) => {
    setBusy(true);
    setError(null);
    try {
      await ctx.clients.multi.deleteMultiRun(runId);
      await load();
    } catch (err) {
      setError(errorMessage(err));
      setBusy(false);
    }
  };

  return (
    <section
      className={styles.section}
      aria-label={translate('Multi-run history', 'features-other')}
      data-testid="multi-history"
    >
      <div className={styles.progressHead}>
        <h3>{translate('Multi-run history', 'features-other')}</h3>
        {loaded && runs.length > 0 && (
          <span className="j-muted">
            {translate('{{count}} stored', 'features-other', {
              count: runs.length,
            })}
          </span>
        )}
      </div>
      {error !== null && <Notice tone="danger">{error}</Notice>}
      {busy && !loaded ? (
        <p className="j-muted">
          {translate('Loading multi-runs…', 'features-other')}
        </p>
      ) : loaded && runs.length === 0 ? (
        <EmptyState title={translate('No multi-runs', 'features-other')}>
          {translate(
            'Multi-instrument backtests you launch land here.',
            'features-other'
          )}
        </EmptyState>
      ) : (
        runs.length > 0 && (
          <div className={styles.tableScroll}>
            <table
              className="j-table"
              aria-label={translate('Multi backtest runs', 'features-other')}
            >
              <thead>
                <tr>
                  <th scope="col">{translate('Created', 'features-other')}</th>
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
                {runs.map(run => (
                  <tr
                    key={run.run_id}
                    data-testid={`multi-history-run-${run.run_id}`}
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
                        data-testid={`multi-history-open-${run.run_id}`}
                        onClick={() =>
                          void ctx.events.emit('multi-backtest.openReport', {
                            runId: run.run_id,
                          })
                        }
                      >
                        {translate('Open report', 'features-other')}
                      </button>{' '}
                      <button
                        type="button"
                        className="j-btn j-btn--sm"
                        disabled={busy}
                        data-testid={`multi-history-delete-${run.run_id}`}
                        onClick={() => void remove(run.run_id)}
                      >
                        {translate('Delete', 'features-other')}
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
  );
}
