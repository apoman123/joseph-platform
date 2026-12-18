/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Multi-backtest feature: launch one Strategy script over
 * many instruments at once and read their pooled aggregate report. Phase
 * 2b completes the feature: the side panel's multi-run history list and
 * the Multi Report bottom panel the `multi-backtest.openReport` deep
 * link opens.
 */

import {createElement, type ReactNode} from 'react';
import type {
  WebFeature,
  WebFeatureContext,
  WebSlotProps,
  WebView,
} from '../../shell/react-bindings';
import {MultiBacktestPanel} from './multi-panel';
import {MultiReportPanel} from './multi-report-panel';
import {createMultiStore} from './multi-store';

/**
 * Asks the shell to show the Multi Report panel, when the host provides
 * the command (embeds and bare test contexts may not).
 * @param ctx Feature context.
 */
function showReportPanel(ctx: WebFeatureContext): void {
  const offered = ctx.commands
    .list()
    .some(command => command.id === 'shell.showPanel');
  if (!offered) return;
  void ctx.commands
    .execute('shell.showPanel', {slot: 'bottom-panel', id: 'multi.report'})
    .catch(() => undefined);
}

/** The multi-backtest feature. */
export const MULTI_BACKTEST_FEATURE: WebFeature = {
  manifest: {
    id: 'multi-backtest',
    version: '0.1.0',
    owner: 'terminal-strategy',
    displayName: 'Multi backtest',
    description:
      'Backtest one Strategy script over many instruments at once and read their pooled aggregate report.',
    uiSlots: ['side-panel', 'bottom-panel'],
    requiredCapabilities: ['strategy'],
    permissions: ['strategy:read', 'strategy:write'],
    settingsSchemaVersion: 1,
    contractVersion: 1,
    removal: {
      notes:
        'Stored multi-runs stay on the market engine; removal deletes only local settings.',
    },
  },
  activate(ctx) {
    const store = createMultiStore(ctx.clients);
    /**
     * Renders the side panel bound to the feature's store.
     * @param props Slot props.
     * @return Element.
     */
    function SideSlot(props: WebSlotProps): ReactNode {
      return createElement(MultiBacktestPanel, {ctx: props.ctx, store});
    }
    /**
     * Renders the Multi Report bottom panel bound to the feature's store.
     * @param props Slot props.
     * @return Element.
     */
    function ReportSlot(props: WebSlotProps): ReactNode {
      return createElement(MultiReportPanel, {ctx: props.ctx, store});
    }
    const view: WebView = SideSlot;
    const report: WebView = ReportSlot;
    const disposers = [
      ctx.slots.contribute('side-panel', {
        id: 'multi-backtest',
        title: 'Multi backtest',
        order: 35,
        icon: 'shapes',
        view,
      }),
      ctx.slots.contribute('bottom-panel', {
        id: 'multi.report',
        title: 'Multi Report',
        order: 52,
        icon: 'chart',
        view: report,
      }),
      ctx.events.on('multi-backtest.openReport', payload => {
        store.openRun(payload.runId);
        showReportPanel(ctx);
      }),
    ];
    return () => {
      for (const dispose of disposers.reverse()) {
        dispose();
      }
    };
  },
};
