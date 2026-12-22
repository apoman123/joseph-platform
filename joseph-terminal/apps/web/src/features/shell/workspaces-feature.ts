/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Workspace tab commands (new, close, reopen, next,
 * previous, go to 1 to 9, duplicate, close others) and the chart view
 * commands of the keymap and the chart's contextual keys: full screen,
 * auto scale, maximize, step one bar, the indicator library (`/`) and the
 * interval prompt (type a number).
 */

import {
  NUMBERED_WORKSPACES,
  activeChart,
  resolveChartSettings,
  activeWorkspace,
  visibleCharts,
} from '@joseph/terminal-shell';
import type {TerminalRuntime} from '../../composition/runtime';
import {ids} from '../../shell/ids';
import type {WebFeature} from '../../shell/react-bindings';
import {translate} from '@joseph/i18n';
import {shellManifest} from './manifest';

/** Command that opens the interval prompt; its argument is `{text}`. */
export const INTERVAL_PROMPT_COMMAND = 'chart.interval.prompt';

/**
 * Returns a new workspace id (valid in pop-out links).
 * @return Id such as `ws-<uuid>`.
 */
export function newWorkspaceId(): string {
  return `ws-${ids.next()}`;
}

/**
 * Creates the workspaces feature: the commands of the workspace tabs.
 * @param runtime Terminal runtime.
 * @return Feature.
 */
export function workspacesFeature(runtime: TerminalRuntime): WebFeature {
  return {
    manifest: shellManifest(
      'shell.workspaces',
      'Workspaces',
      'Workspace tabs above the top bar, each with its own charts and layout.',
      {uiSlots: ['workspace']}
    ),
    activate(ctx) {
      const shown = () =>
        activeWorkspace(runtime.workspaces.get().set).workspace_id;
      const commands = [
        {
          id: 'workspace.new',
          title: 'New workspace',
          run: () =>
            void runtime.dispatchWorkspaces({
              type: 'new',
              workspaceId: newWorkspaceId(),
            }),
        },
        {
          id: 'workspace.close',
          title: 'Close workspace',
          run: () =>
            void runtime.dispatchWorkspaces({
              type: 'close',
              workspaceId: shown(),
            }),
        },
        {
          id: 'workspace.reopen',
          title: 'Reopen closed workspace',
          run: () => void runtime.dispatchWorkspaces({type: 'reopen'}),
        },
        {
          id: 'workspace.next',
          title: 'Next workspace',
          run: () => void runtime.dispatchWorkspaces({type: 'step', by: 1}),
        },
        {
          id: 'workspace.previous',
          title: 'Previous workspace',
          run: () => void runtime.dispatchWorkspaces({type: 'step', by: -1}),
        },
        {
          id: 'workspace.duplicate',
          title: 'Duplicate workspace',
          run: () =>
            void runtime.dispatchWorkspaces({
              type: 'duplicate',
              workspaceId: shown(),
              newId: newWorkspaceId(),
            }),
        },
        {
          id: 'workspace.closeOthers',
          title: 'Close other workspaces',
          run: () =>
            void runtime.dispatchWorkspaces({
              type: 'closeOthers',
              workspaceId: shown(),
            }),
        },
        ...Array.from({length: NUMBERED_WORKSPACES}, (_, i) => ({
          id: `workspace.switch.${i + 1}`,
          title: `Show workspace ${i + 1}`,
          run: () =>
            void runtime.dispatchWorkspaces({type: 'select', number: i + 1}),
        })),
      ];
      const disposers = commands.map(command => ctx.commands.register(command));
      return () => {
        for (const dispose of disposers.splice(0).reverse()) {
          dispose();
        }
      };
    },
  };
}

/**
 * Toggles full screen for the Terminal page.
 * @param root Element shown full screen.
 * @return Resolves once the browser answered; refusals are ignored.
 */
async function toggleFullscreen(root: HTMLElement): Promise<void> {
  try {
    if (document.fullscreenElement) await document.exitFullscreen();
    else await root.requestFullscreen();
  } catch {
    // The browser refused (no user gesture, or not allowed in a frame).
  }
}

/**
 * Creates the chart keys feature: full screen, auto scale, maximize, step
 * one bar, the indicator library and the interval prompt.
 * @param runtime Terminal runtime.
 * @return Feature.
 */
export function chartKeysFeature(runtime: TerminalRuntime): WebFeature {
  return {
    manifest: shellManifest(
      'shell.chart-keys',
      'Chart keys',
      'Full screen, auto scale, maximize, bar stepping, the indicator library and interval typing.',
      {uiSlots: ['workspace']}
    ),
    activate(ctx) {
      const port = () =>
        runtime.charts.get(activeChart(runtime.workspace.get()).chart_id);
      const step = (bars: number) => {
        const chart = port();
        if (!chart) return;
        chart.scrollByBars(bars);
      };
      const commands = [
        {
          id: 'app.fullscreen.toggle',
          title: 'Toggle full screen',
          run: () => toggleFullscreen(document.documentElement),
        },
        {
          id: 'chart.scale.auto',
          title: 'Toggle automatic price scale',
          run: () => {
            // Saved in the chart's settings, so the price-scale toggles and
            // the next visit agree.
            const chart = activeChart(runtime.workspace.get());
            const on = !resolveChartSettings(chart.settings).scales.auto;
            runtime.dispatch({
              type: 'patchChartSettings',
              chartId: chart.chart_id,
              patch: {
                scales: on ? {auto: true, lock_ratio: false} : {auto: false},
              },
            });
            ctx.notifier.notify(
              on ? translate('Auto scale on') : translate('Auto scale off'),
              'info'
            );
          },
        },
        {
          id: 'chart.maximize.toggle',
          title: 'Maximize the chart, or show all charts',
          run: () => {
            const doc = runtime.workspace.get();
            if (runtime.maximized.get() !== null) {
              runtime.maximized.set(null);
            } else if (visibleCharts(doc).length > 1) {
              runtime.maximized.set(activeChart(doc).chart_id);
            }
          },
        },
        {
          id: 'chart.pan.backward',
          title: 'Step back one bar',
          run: () => void step(-1),
        },
        {
          id: 'chart.pan.forward',
          title: 'Step forward one bar',
          run: () => void step(1),
        },
        {
          id: 'indicators.open',
          title: 'Open indicators',
          run: () => void runtime.indicatorLibrary.set(true),
        },
        {
          id: INTERVAL_PROMPT_COMMAND,
          title: 'Change the interval',
          run: (args?: unknown) => {
            // Command arguments are untyped: only a typed string is kept.
            const typed = (args as {text?: unknown} | undefined)?.text;
            const text = typeof typed === 'string' ? typed : '';
            runtime.intervalPrompt.update(current => (current ?? '') + text);
          },
        },
      ];
      const disposers = commands.map(command => ctx.commands.register(command));
      // Another layout shows other charts: the maximized one may be gone.
      disposers.push(
        runtime.workspace.subscribe(doc => {
          const id = runtime.maximized.get();
          if (id !== null && !visibleCharts(doc).some(c => c.chart_id === id)) {
            runtime.maximized.set(null);
          }
        })
      );
      return () => {
        for (const dispose of disposers.splice(0).reverse()) {
          dispose();
        }
      };
    },
  };
}
