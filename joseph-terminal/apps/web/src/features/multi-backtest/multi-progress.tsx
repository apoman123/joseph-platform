/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The multi-backtest progress view: it polls the active
 * multi-run once per second like the screener's screen job, shows the
 * done/total line, one row per instrument (pending, complete or failed
 * with its error entry) and the deep-link buttons the completed rows
 * carry. A cancel control stops the working run through the store; the
 * next poll shows it cancelled. Opening the reports themselves is a
 * later phase.
 */

'use client';
import type {MultiClient, MultiRun} from '@joseph/contracts';
import {translate} from '@joseph/i18n';
import {useEffect, useRef, useState, type ReactNode} from 'react';
import {useStore, type WebFeatureContext} from '../../shell/react-bindings';
import {errorMessage} from '../trading/ui/hooks';
import type {MultiStore} from './multi-store';
import styles from './multi.module.css';

/** Poll interval while a multi-run works. */
export const MULTI_POLL_MS = 1000;

/** Progress state of one multi-run. */
export interface MultiRunProgress {
  /** Latest run record, or null before the first poll. */
  run: MultiRun | null;
  /** Message of the last failed request, or null. */
  error: string | null;
  /** Whether the run is pending or running. */
  working: boolean;
}

/** Props of the progress view. */
export interface MultiProgressProps {
  /** Feature context; its client answers the polls. */
  ctx: WebFeatureContext;
  /** Feature store; it carries the tracked run id. */
  store: MultiStore;
}

/**
 * Tells whether a multi-run is still working.
 * @param run Run or null.
 * @return True while pending or running.
 */
export function isWorking(run: MultiRun | null): boolean {
  return !!run && (run.status === 'pending' || run.status === 'running');
}

/**
 * Fetches a multi-run and polls it until it completes, fails or its id
 * changes; the latest id wins and older polls are ignored.
 * @param multi Multi client.
 * @param runId The run to track, or null.
 * @param pollMs Poll interval.
 * @return Run state.
 */
export function useMultiRun(
  multi: MultiClient,
  runId: string | null,
  pollMs: number = MULTI_POLL_MS
): MultiRunProgress {
  const [run, setRun] = useState<MultiRun | null>(null);
  const [error, setError] = useState<string | null>(null);
  // The latest run id wins; older polls are ignored.
  const current = useRef<string | null>(null);
  // Fetch the tracked run's first state as soon as the id changes.
  useEffect(() => {
    if (!runId) {
      setRun(null);
      setError(null);
      return;
    }
    current.current = runId;
    let alive = true;
    multi.multiRunStatus(runId).then(
      next => {
        if (alive && current.current === runId) setRun(next);
      },
      (err: unknown) => {
        if (alive) setError(errorMessage(err));
      }
    );
    return () => {
      alive = false;
    };
  }, [multi, runId]);
  // Poll every pollMs while the run works.
  useEffect(() => {
    if (!run || !isWorking(run)) return;
    let alive = true;
    const timer = setTimeout(() => {
      multi.multiRunStatus(run.run_id).then(
        next => {
          if (alive && current.current === next.run_id) setRun(next);
        },
        (err: unknown) => {
          if (alive) setError(errorMessage(err));
        }
      );
    }, pollMs);
    return () => {
      alive = false;
      clearTimeout(timer);
    };
  }, [multi, run, pollMs]);
  return {run, error, working: isWorking(run)};
}

/**
 * Renders the progress of the multi-run the store tracks.
 * @param props Context and store.
 * @return Element, or null when no run is tracked.
 */
export function MultiProgress({ctx, store}: MultiProgressProps): ReactNode {
  const state = useStore(store.state);
  const {cancelling, cancelError} = state;
  const {run, error, working} = useMultiRun(
    ctx.clients.multi,
    state.activeRunId
  );
  if (state.activeRunId === null) return null;
  const outcomes = run?.outcomes ?? [];
  const selected =
    run?.resolution?.selected ?? outcomes.map(item => item.instrument_id);
  const done = outcomes.filter(item => item.error === null).length;
  const failed = outcomes.filter(item => item.error !== null).length;
  const headline =
    run === null
      ? translate('Polling {{runId}}…', 'features-other', {
          runId: state.activeRunId,
        })
      : translate(
          '{{status}} · {{done}}/{{total}} complete',
          'features-other',
          {
            status: run.status,
            done,
            total: selected.length,
          }
        ) +
        (failed > 0
          ? translate(', {{count}} failed', 'features-other', {count: failed})
          : '');
  return (
    <section
      className={styles.section}
      aria-label={translate('Multi-run progress', 'features-other')}
      data-testid="multi-progress"
    >
      <div className={styles.progressHead}>
        <strong data-testid="multi-progress-status">{headline}</strong>
        {run?.status === 'complete' && (
          <button
            type="button"
            className="j-btn j-btn--sm"
            data-testid="multi-progress-open-report"
            onClick={() =>
              void ctx.events.emit('multi-backtest.openReport', {
                runId: run.run_id,
              })
            }
          >
            {translate('Open aggregate report', 'features-other')}
          </button>
        )}
        {working && (
          <button
            type="button"
            className="j-btn j-btn--sm j-btn--ghost"
            data-testid="multi-progress-cancel"
            disabled={cancelling}
            onClick={() => void store.cancelRun()}
          >
            {cancelling
              ? translate('Cancelling…', 'features-other')
              : translate('Cancel run', 'features-other')}
          </button>
        )}
      </div>
      {run !== null && run.error !== null && (
        <p
          className="j-field__error"
          role="alert"
          data-testid="multi-progress-run-error"
        >
          {run.error}
        </p>
      )}
      {cancelError !== null && (
        <p
          className="j-field__error"
          role="alert"
          data-testid="multi-progress-cancel-error"
        >
          {cancelError}
        </p>
      )}
      {error !== null && (
        <p
          className="j-field__error"
          role="alert"
          data-testid="multi-progress-error"
        >
          {error}
        </p>
      )}
      <ul className={styles.progressRows} data-testid="multi-progress-rows">
        {selected.map(instrumentId => {
          const outcome = outcomes.find(
            item => item.instrument_id === instrumentId
          );
          const status =
            outcome === undefined
              ? 'pending'
              : outcome.error !== null
                ? 'failed'
                : 'complete';
          return (
            <li
              key={instrumentId}
              data-testid={`multi-progress-row-${instrumentId}`}
              data-status={status}
            >
              <span className={styles.progressId}>{instrumentId}</span>
              <span
                className={styles.progressState}
                data-testid={`multi-progress-state-${instrumentId}`}
              >
                {status}
              </span>
              {outcome !== undefined && outcome.error !== null && (
                <span
                  className="j-field__error"
                  data-testid={`multi-progress-error-${instrumentId}`}
                >
                  {outcome.error}
                </span>
              )}
              {outcome !== undefined && outcome.run_id !== null && (
                <>
                  <span
                    className="j-muted"
                    data-testid={`multi-progress-run-${instrumentId}`}
                  >
                    {outcome.run_id}
                  </span>
                  <button
                    type="button"
                    className="j-btn j-btn--ghost j-btn--sm"
                    data-testid={`multi-progress-open-${instrumentId}`}
                    onClick={() =>
                      void ctx.events.emit('strategy.openSavedRun', {
                        runId: outcome.run_id ?? '',
                        instrumentId,
                      })
                    }
                  >
                    {translate('Open report', 'features-other')}
                  </button>
                </>
              )}
            </li>
          );
        })}
      </ul>
      {working && (
        <p className="j-muted" data-testid="multi-progress-working">
          {translate('Polling every {{seconds}} s…', 'features-other', {
            seconds: MULTI_POLL_MS / 1000,
          })}
        </p>
      )}
    </section>
  );
}
