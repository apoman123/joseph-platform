/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Alert items of the chart's right-click menu: "Add alert"
 * at the pointer's price, and, on an alert line or its tag, Edit, Pause or
 * Resume, and Delete for that alert.
 */

'use client';
import type {WritableStore} from '@joseph/feature-registry';
import type {Timeframe} from '@joseph/contracts';
import {translate} from '@joseph/i18n';
import type {ReactNode} from 'react';
import {formatNumber} from '../../shell/format';
import {useStore, type WebFeatureContext} from '../../shell/react-bindings';
import {errorMessage} from '../trading/ui/hooks';
import {alertTitle, jobInput} from './alert-model';
import type {AlertsRuntime} from './alerts-runtime';

/** The latest chart right-click. */
export interface AlertMenuState {
  /** Chart. */
  chartId: string;
  /** Chart symbol. */
  instrumentId: string;
  /** Chart timeframe. */
  timeframe: Timeframe;
  /** Price under the pointer, or null off the price pane. */
  price: number | null;
  /** Alert line right-clicked, if any. */
  jobId: string | null;
}

/** Props of the menu items. */
export interface AlertChartMenuProps {
  /** Feature context. */
  ctx: WebFeatureContext;
  /** Alerts runtime. */
  runtime: AlertsRuntime;
  /** Latest right-click. */
  menu: WritableStore<AlertMenuState | null>;
}

/**
 * Renders the alert items of the chart menu.
 * @param props Context, runtime and the right-click.
 * @return Items, or null when no menu is open.
 */
export function AlertChartMenu({
  ctx,
  runtime,
  menu,
}: AlertChartMenuProps): ReactNode {
  const state = useStore(menu);
  const jobs = useStore(runtime.jobs);
  if (!state) return null;
  const job = state.jobId
    ? (jobs ?? []).find(j => j.job_id === state.jobId)
    : undefined;
  const fail = (err: unknown) =>
    void ctx.notifier.notify(errorMessage(err), 'error');
  return (
    <div
      role="group"
      aria-label={translate('Alerts', 'features-other')}
      data-testid="alert-context-menu"
    >
      {job && (
        <>
          <p className="chart-menu__price">
            {translate('Alert: {{title}}', 'features-other', {
              title: alertTitle(job),
            })}
          </p>
          <button
            type="button"
            role="menuitem"
            className="j-menu__item"
            onClick={() => {
              menu.set(null);
              runtime.dialog.set({mode: 'edit', job});
            }}
          >
            {translate('Edit alert…', 'features-other')}
          </button>
          <button
            type="button"
            role="menuitem"
            className="j-menu__item"
            onClick={() => {
              menu.set(null);
              runtime.save(jobInput(job, !job.enabled), job.job_id).catch(fail);
            }}
          >
            {job.enabled
              ? translate('Pause alert', 'features-other')
              : translate('Resume alert', 'features-other')}
          </button>
          <button
            type="button"
            role="menuitem"
            className="j-menu__item"
            onClick={() => {
              menu.set(null);
              runtime
                .remove(job.job_id)
                .then(
                  () =>
                    void ctx.notifier.notify(
                      translate('Alert deleted.', 'features-other'),
                      'info'
                    ),
                  fail
                );
            }}
          >
            {translate('Delete alert', 'features-other')}
          </button>
        </>
      )}
      {state.price !== null && (
        <button
          type="button"
          role="menuitem"
          className="j-menu__item"
          data-testid="alert-menu-add"
          onClick={() => {
            menu.set(null);
            void runtime.createAt(
              state.instrumentId,
              state.timeframe,
              state.price
            );
          }}
        >
          {translate('Add alert at {{price}}…', 'features-other', {
            price: formatNumber(state.price, 2),
          })}
        </button>
      )}
    </div>
  );
}
