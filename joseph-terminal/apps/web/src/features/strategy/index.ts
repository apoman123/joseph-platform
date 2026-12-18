/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Strategy feature: Strategy scripts (built-in, plugin or
 * owned) with declared inputs, closed-bar backtests and activation in
 * alert, paper or shadow mode, and the Strategy Report of the strategies
 * on the chart in the bottom dock. A `strategy.openSavedRun` deep link
 * from the multi-backtest feature opens a stored run's Strategy Report
 * here. Automatic live trading cannot be enabled from here.
 */

import {createElement} from 'react';
import type {
  WebFeature,
  WebSlotProps,
  WebView,
} from '../../shell/react-bindings';
import {StrategyPanel} from './strategy-panel';
import {StrategyReportPanel} from './strategy-report-panel';
import {createStrategyController} from './strategy-store';

/** The strategy feature. */
export const STRATEGY_FEATURE: WebFeature = {
  manifest: {
    id: 'strategy',
    version: '2.1.0',
    owner: 'terminal-strategy',
    displayName: 'Strategies',
    description:
      'Backtest and activate Strategy scripts (the built-ins, installed plugins and your own scripts) and read their Strategy Report.',
    uiSlots: ['side-panel', 'bottom-panel'],
    requiredCapabilities: ['strategy'],
    permissions: ['strategy:read', 'strategy:write'],
    settingsSchemaVersion: 1,
    contractVersion: 1,
    removal: {
      notes:
        'Activations live on the server and keep running until paused or deleted.',
    },
  },
  activate(ctx) {
    const controller = createStrategyController(ctx);
    /**
     * Renders the strategy panel bound to the feature's controller.
     * @param props Slot props.
     * @return Element.
     */
    function StrategySlot(props: WebSlotProps) {
      return createElement(StrategyPanel, {ctx: props.ctx, controller});
    }
    /**
     * Renders the Strategy Report bound to the feature's controller.
     * @param props Slot props.
     * @return Element.
     */
    function ReportSlot(props: WebSlotProps) {
      return createElement(StrategyReportPanel, {ctx: props.ctx, controller});
    }
    /**
     * Asks the shell to show the Strategy Report panel, when the host
     * provides the command (embeds and bare test contexts may not).
     */
    function showReportPanel(): void {
      const offered = ctx.commands
        .list()
        .some(command => command.id === 'shell.showPanel');
      if (!offered) return;
      void ctx.commands
        .execute('shell.showPanel', {
          slot: 'bottom-panel',
          id: 'strategy.report',
        })
        .catch(() => undefined);
    }
    const view: WebView = StrategySlot;
    const report: WebView = ReportSlot;
    const disposers = [
      ctx.slots.contribute('side-panel', {
        id: 'strategy',
        title: 'Strategy',
        order: 30,
        icon: 'workflow',
        view,
      }),
      ctx.slots.contribute('bottom-panel', {
        id: 'strategy.report',
        title: 'Strategy Report',
        order: 50,
        icon: 'chart',
        view: report,
      }),
      ctx.events.on('strategy.openSavedRun', payload => {
        void controller.openSaved(payload.runId);
        showReportPanel();
      }),
    ];
    return () => {
      for (const dispose of disposers.reverse()) {
        dispose();
      }
    };
  },
};
