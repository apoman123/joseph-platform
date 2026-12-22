/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Alert manager: create, edit, enable and delete alert jobs.
 * A condition is a built-in alert script (price crossing, channel, moving
 * average cross, RSI, volume spike, percent change, breakout), an owned
 * alert, indicator or strategy script, a study on the chart (a plot, an
 * alert condition or any `alert()` call), or a quick price alert (price
 * crossing, crossing up or down, greater or less than a value). The market
 * engine evaluates it on one symbol and timeframe with TradingView's
 * frequencies: only once, once per bar and every time on live prices, once
 * per bar close on closed bars. A job may expire, and its message (with
 * `{{ticker}}`-style placeholders) titles it in the list. Matches go to the
 * alert log and the selected notification destinations, never to trading.
 */

'use client';
import {formatUtcDateTime} from '@joseph/chart-trading';
import type {AlertJob} from '@joseph/contracts';
import {translate} from '@joseph/i18n';
import type {ReactNode} from 'react';
import {useStore, type WebFeatureContext} from '../../shell/react-bindings';
import {errorMessage} from '../trading/ui/hooks';
import {EmptyState, InstrumentLabel, Notice} from '../trading/ui/primitives';
import {AlertDialogHost} from './alert-host';
import {
  FREQUENCY_LABELS,
  alertStatus,
  alertTitle,
  jobInput,
} from './alert-model';
import type {AlertsRuntime} from './alerts-runtime';
import styles from './alerts.module.css';

export {
  FREQUENCY_LABELS,
  alertStatus,
  alertTitle,
  catalogCondition,
  jobInput,
  ownedCondition,
  type AlertCondition,
  type AlertFrequency,
} from './alert-model';

/** Props of the alert manager. */
export interface AlertManagerProps {
  /** Feature context. */
  ctx: WebFeatureContext;
  /** Alerts runtime (jobs, dialog). */
  runtime: AlertsRuntime;
}

/**
 * Renders the alert jobs with create, edit, enable/disable and delete.
 * @param props Feature context and alerts runtime.
 * @return Panel element.
 */
export function AlertManager({ctx, runtime}: AlertManagerProps): ReactNode {
  const jobs = useStore(runtime.jobs);
  const conditions = useStore(runtime.conditions);
  const error = useStore(runtime.error);
  const hosts = useStore(runtime.hosts);
  const scripts = ctx.clients.scripts;
  const fire = ctx.clients.demo && typeof scripts.fireDemoAlert === 'function';
  const toggle = async (job: AlertJob, enabled: boolean) => {
    try {
      await runtime.save(jobInput(job, enabled), job.job_id);
    } catch (err) {
      runtime.error.set(errorMessage(err));
    }
  };
  const remove = async (job: AlertJob) => {
    try {
      await runtime.remove(job.job_id);
    } catch (err) {
      runtime.error.set(errorMessage(err));
    }
  };
  const fireNow = async (job: AlertJob) => {
    try {
      const signal = await scripts.fireDemoAlert?.(job.job_id);
      if (signal) runtime.notice([signal], {live: true});
      await runtime.reload();
    } catch (err) {
      runtime.error.set(errorMessage(err));
    }
  };
  return (
    <section
      className={styles.panel}
      aria-label={translate('Alert manager', 'features-other')}
    >
      <div className={styles.toolbar}>
        <button
          type="button"
          className="j-btn j-btn--sm j-btn--primary"
          data-testid="alert-create"
          disabled={!conditions.length}
          onClick={() => void runtime.dialog.set({mode: 'new', prefill: null})}
        >
          {translate('Create alert', 'features-other')}
        </button>
        {ctx.clients.demo && (
          <span className="j-badge j-badge--demo">
            {translate('Demo', 'features-other')}
          </span>
        )}
        <span className={styles.grow} />
        <span className="j-muted">
          {translate('{{count}} alerts', 'features-other', {
            count: jobs?.length ?? 0,
          })}
        </span>
      </div>
      {error && <Notice tone="danger">{error}</Notice>}
      {jobs !== null && jobs.length === 0 ? (
        <EmptyState title={translate('No alerts yet', 'features-other')}>
          {translate(
            'Create an alert to be notified when a condition is met: a price crossing or level, or a script condition (channels, moving-average crosses, RSI levels, volume spikes, percent moves, breakouts or your own scripts), once, once per bar, on bar close or every time.',
            'features-other'
          )}
        </EmptyState>
      ) : (
        <div className={styles.scroll}>
          <table
            className="j-table"
            aria-label={translate('Alert jobs', 'features-other')}
          >
            <thead>
              <tr>
                <th>{translate('Alert', 'features-other')}</th>
                <th>{translate('Instrument', 'features-other')}</th>
                <th>{translate('TF', 'features-other')}</th>
                <th>{translate('Trigger', 'features-other')}</th>
                <th>{translate('Status', 'features-other')}</th>
                <th className="j-num">
                  {translate('Fired', 'features-other')}
                </th>
                <th>{translate('Last fired', 'features-other')}</th>
                <th>
                  <span className={styles.srOnly}>
                    {translate('Actions', 'features-other')}
                  </span>
                </th>
              </tr>
            </thead>
            <tbody>
              {(jobs ?? []).map(job => {
                const status = alertStatus(job);
                const title = alertTitle(job);
                const summary = job.title || job.script_id || '';
                const action = !job.enabled
                  ? 'Enable'
                  : status === 'Active' || status === 'Error'
                    ? 'Pause'
                    : 'Restart';
                return (
                  <tr key={job.job_id} data-testid={`alert-job-${job.job_id}`}>
                    <td title={job.script_id ?? undefined}>
                      <div>{title}</div>
                      {summary && summary !== title && (
                        <div className={styles.hint}>{summary}</div>
                      )}
                    </td>
                    <td>
                      <InstrumentLabel instrumentId={job.instrument_id} />
                    </td>
                    <td>{job.tf}</td>
                    <td>
                      {FREQUENCY_LABELS[job.frequency ?? 'once_per_bar_close']}
                    </td>
                    <td>
                      <span
                        data-testid={`alert-state-${job.job_id}`}
                        className={
                          status === 'Error'
                            ? 'j-badge j-badge--stale'
                            : status === 'Active'
                              ? 'j-badge j-badge--live'
                              : 'j-badge'
                        }
                        title={
                          job.last_error ??
                          (job.last_checked_ms
                            ? translate(
                                'Last check {{time}}',
                                'features-other',
                                {
                                  time: formatUtcDateTime(job.last_checked_ms),
                                }
                              )
                            : undefined)
                        }
                      >
                        {status}
                      </span>
                      {job.last_error && (
                        <span className={styles.error}> {job.last_error}</span>
                      )}
                    </td>
                    <td className="j-num">{job.emitted ?? 0}</td>
                    <td className="j-tabular">
                      {job.last_fired_ms
                        ? formatUtcDateTime(job.last_fired_ms)
                        : '—'}
                    </td>
                    <td className={styles.actions}>
                      <button
                        type="button"
                        className="j-btn j-btn--sm"
                        onClick={() => void toggle(job, action !== 'Pause')}
                      >
                        {translate(action, 'features-other')}
                      </button>
                      <button
                        type="button"
                        className="j-btn j-btn--sm j-btn--ghost"
                        onClick={() =>
                          void runtime.dialog.set({mode: 'edit', job})
                        }
                      >
                        {translate('Edit', 'features-other')}
                      </button>
                      <button
                        type="button"
                        className="j-btn j-btn--sm j-btn--ghost"
                        onClick={() => void remove(job)}
                      >
                        {translate('Delete', 'features-other')}
                      </button>
                      {fire && (
                        <button
                          type="button"
                          className="j-btn j-btn--sm j-btn--ghost"
                          title={translate(
                            'DEMO: fire this alert now',
                            'features-other'
                          )}
                          data-testid={`alert-fire-${job.job_id}`}
                          onClick={() => void fireNow(job)}
                        >
                          {translate('Fire (demo)', 'features-other')}
                        </button>
                      )}
                    </td>
                  </tr>
                );
              })}
            </tbody>
          </table>
        </div>
      )}
      {hosts === 0 && <AlertDialogHost ctx={ctx} runtime={runtime} />}
    </section>
  );
}
