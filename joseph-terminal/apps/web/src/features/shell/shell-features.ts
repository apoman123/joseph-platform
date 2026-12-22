/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Shell features: workspace commands (layouts, chart sync,
 * export, share link, showing a panel tab), the theme toggle and the
 * command palette.
 */

import type {LayoutId, PriceScaleMode} from '@joseph/contracts';
import type {Notifier} from '@joseph/feature-registry';
import {
  activeChart,
  cycleLayout,
  desktopShareLink,
  encodeShareLink,
  neighborChartId,
  terminalHotkeysFor,
  type ChartDirection,
} from '@joseph/terminal-shell';
import type {TerminalRuntime} from '../../composition/runtime';
import type {WebFeature} from '../../shell/react-bindings';
import {translate} from '@joseph/i18n';
import {shellManifest} from './manifest';
import {
  WORKSPACE_FILE_NAME,
  buildWorkspaceExport,
  exportWorkspaceToDesktop,
  exportedMessage,
} from './workspace-files';

/** Command that opens the keyboard shortcut settings. */
export const KEYBOARD_SETTINGS_COMMAND = 'shell.keyboard.open';

/** Chart grid layouts with their labels, in menu order. */
export const LAYOUT_LABELS: Readonly<Record<LayoutId, string>> = {
  '1': 'Single chart',
  '2h': 'Two charts side by side',
  '2v': 'Two charts stacked',
  '4': 'Four charts',
  '8': 'Eight charts',
};

/**
 * Binds every fixed Terminal key (`TERMINAL_HOTKEYS`) that targets one of
 * the given command ids. Configurable shortcuts come from the keymap, which
 * the runtime applies to the hotkey dispatcher.
 * @param bind Binds one key combination to a command id.
 * @param ids Command ids owned by the feature.
 */
export function bindDefaultHotkeys(
  bind: (combo: string, commandId: string) => void,
  ids: readonly string[]
): void {
  for (const [combo, commandId] of terminalHotkeysFor(ids)) {
    bind(combo, commandId);
  }
}

/** Chart focus commands by direction. */
const FOCUS_COMMANDS: ReadonlyArray<[ChartDirection, string]> = [
  ['left', 'Focus the chart to the left'],
  ['right', 'Focus the chart to the right'],
  ['up', 'Focus the chart above'],
  ['down', 'Focus the chart below'],
];

/** Price scale toggles: mode and command title. */
const SCALE_COMMANDS: ReadonlyArray<[PriceScaleMode, string]> = [
  ['log', 'Toggle logarithmic price scale'],
  ['percent', 'Toggle percent price scale'],
];

/**
 * Copies a share link and reports the result.
 * @param notifier Toasts.
 * @param link Link to copy.
 * @param done Message after a successful copy.
 * @return Resolves once reported.
 */
async function copyShareLink(
  notifier: Notifier,
  link: string,
  done: string
): Promise<void> {
  try {
    await navigator.clipboard.writeText(link);
    notifier.notify(done, 'success');
  } catch {
    notifier.notify(
      translate('Copy failed. Allow clipboard access and try again.'),
      'error'
    );
  }
}

/** What a workspace share link carries, for the copy confirmation. */
const SHARE_LINK_CONTENTS =
  'It contains layout and chart settings, not drawings or account data.';

/**
 * Creates the workspace feature: layout and sync commands, workspace export
 * and share link (and, in the desktop app, the `joseph://` link and the
 * native save dialog), and `shell.showPanel` for other features.
 * @param runtime Terminal runtime.
 * @return Feature.
 */
export function workspaceFeature(runtime: TerminalRuntime): WebFeature {
  return {
    manifest: shellManifest(
      'shell.workspace',
      'Workspace',
      'Layouts, chart sync, export and share links.',
      {
        uiSlots: ['workspace'],
      }
    ),
    activate(ctx) {
      let nonce = 0;
      ctx.commands.register({
        id: 'shell.showPanel',
        title: 'Show a panel tab',
        run: args => {
          // Command arguments are untyped; check every field before use.
          const request = args as {slot?: unknown; id?: unknown} | undefined;
          if (
            (request?.slot !== 'side-panel' &&
              request?.slot !== 'bottom-panel') ||
            typeof request.id !== 'string'
          ) {
            return;
          }
          // A new nonce makes a repeated request for the same tab a new
          // value, so the dock reacts again (e.g. after the user switched).
          nonce += 1;
          runtime.panelRequest.set({slot: request.slot, id: request.id, nonce});
        },
      });
      const ids: string[] = [];
      for (const layout of Object.keys(LAYOUT_LABELS) as LayoutId[]) {
        const id = `layout.${layout}`;
        ids.push(id);
        ctx.commands.register({
          id,
          title: `Show ${LAYOUT_LABELS[layout].toLowerCase()}`,
          run: () => void runtime.dispatch({type: 'setLayout', layout}),
        });
      }
      for (const key of [
        'crosshair',
        'instrument',
        'timeframe',
        'viewport',
      ] as const) {
        ctx.commands.register({
          id: `sync.${key}`,
          title: `Toggle ${key} sync across charts`,
          run: () =>
            void runtime.dispatch({
              type: 'setSync',
              key,
              value: !runtime.workspace.get().sync[key],
            }),
        });
      }
      for (const [step, id, title] of [
        [1, 'layout.next', 'Show the next chart layout'],
        [-1, 'layout.previous', 'Show the previous chart layout'],
      ] as const) {
        ctx.commands.register({
          id,
          title,
          run: () =>
            void runtime.dispatch({
              type: 'setLayout',
              layout: cycleLayout(runtime.workspace.get().layout, step),
            }),
        });
      }
      for (const [direction, title] of FOCUS_COMMANDS) {
        ctx.commands.register({
          id: `chart.focus.${direction}`,
          title,
          run: () => {
            const chartId = neighborChartId(runtime.workspace.get(), direction);
            if (chartId) runtime.dispatch({type: 'setActiveChart', chartId});
          },
        });
      }
      for (const [mode, title] of SCALE_COMMANDS) {
        ctx.commands.register({
          id: `chart.scale.${mode}`,
          title,
          run: () => {
            const chart = activeChart(runtime.workspace.get());
            runtime.dispatch({
              type: 'setPriceScale',
              chartId: chart.chart_id,
              priceScale: chart.price_scale === mode ? 'linear' : mode,
            });
          },
        });
      }
      ctx.commands.register({
        id: 'workspace.export',
        title: 'Export workspace as JSON (layout and drawings)',
        run: async () => {
          // The desktop app shows its native save dialog.
          if (runtime.desktop) {
            await exportWorkspaceToDesktop(
              runtime,
              runtime.desktop,
              ctx.notifier
            );
            return;
          }
          // Drawings of every instrument in this workspace, as saved.
          const file = buildWorkspaceExport(runtime);
          const blob = new Blob([file.text], {type: 'application/json'});
          const url = URL.createObjectURL(blob);
          const link = document.createElement('a');
          link.href = url;
          link.download = WORKSPACE_FILE_NAME;
          link.click();
          URL.revokeObjectURL(url);
          ctx.notifier.notify(exportedMessage(file), 'success');
        },
      });
      ctx.commands.register({
        id: 'workspace.share',
        title: 'Copy workspace share link',
        run: () =>
          copyShareLink(
            ctx.notifier,
            `${window.location.origin}${window.location.pathname}#ws=${encodeShareLink(runtime.workspace.get())}`,
            translate('Share link copied. {{contents}}', 'shell', {
              contents: translate(SHARE_LINK_CONTENTS),
            })
          ),
      });
      if (runtime.desktop) {
        ctx.commands.register({
          id: 'workspace.shareDesktop',
          title: 'Copy workspace desktop link (joseph://)',
          run: () =>
            copyShareLink(
              ctx.notifier,
              desktopShareLink(encodeShareLink(runtime.workspace.get())),
              translate(
                'Desktop link copied; it opens in the Joseph desktop app. {{contents}}',
                'shell',
                {contents: translate(SHARE_LINK_CONTENTS)}
              )
            ),
        });
      }
      bindDefaultHotkeys((combo, id) => ctx.hotkeys.bind(combo, id), ids);
      return () => undefined;
    },
  };
}

/**
 * Creates the theme feature: a command that switches between the night and
 * daylight themes.
 * @param runtime Terminal runtime.
 * @return Feature.
 */
export function themeFeature(runtime: TerminalRuntime): WebFeature {
  return {
    manifest: shellManifest(
      'shell.theme',
      'Theme',
      'Night and daylight themes.'
    ),
    activate(ctx) {
      ctx.commands.register({
        id: 'theme.toggle',
        title: 'Switch between night and daylight theme',
        run: () =>
          void runtime.theme.update(theme =>
            theme === 'dark' ? 'light' : 'dark'
          ),
      });
      return () => undefined;
    },
  };
}

/**
 * Creates the command palette feature: the command (and default hotkey)
 * that opens the palette, and the one that opens the keyboard shortcut
 * settings.
 * @param runtime Terminal runtime.
 * @return Feature.
 */
export function paletteFeature(runtime: TerminalRuntime): WebFeature {
  return {
    manifest: shellManifest(
      'shell.palette',
      'Command palette',
      'Search and run any command.'
    ),
    activate(ctx) {
      ctx.commands.register({
        id: 'palette.open',
        title: 'Open command palette',
        run: () => void runtime.palette.set({open: true, query: '', index: 0}),
      });
      ctx.commands.register({
        id: KEYBOARD_SETTINGS_COMMAND,
        title: 'Keyboard shortcuts',
        run: () => void runtime.keyboardSettings.set(true),
      });
      bindDefaultHotkeys(
        (combo, id) => ctx.hotkeys.bind(combo, id),
        ['palette.open']
      );
      return () => undefined;
    },
  };
}
