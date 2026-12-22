/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Drawing features: history/selection commands and one
 * removable feature per drawing tool.
 */

import {
  ERASER_MODE,
  MEASURE_MODE,
  ZOOM_MODE,
  removeAllDrawings,
  type ToolPlugin,
} from '@joseph/drawing-core';
import {TERMINAL_TOOLS} from '@joseph/drawing-tools';
import {createStore} from '@joseph/feature-registry';
import {translate} from '@joseph/i18n';
import {createElement} from 'react';
import type {TerminalRuntime} from '../../composition/runtime';
import type {WebFeature} from '../../shell/react-bindings';
import {RemoveDrawingsMenuItem} from './drawing-menus';
import {ObjectsPanel} from './objects-panel';
import {bindDefaultHotkeys} from '../shell/shell-features';
import {shellManifest} from '../shell/manifest';

/**
 * Returns the active chart's drawing controller.
 * @param runtime Runtime.
 * @return Controller, or undefined while the chart has not mounted one.
 */
function activeController(runtime: TerminalRuntime) {
  return runtime.drawing.controllers.get(runtime.selection.get().chartId);
}

/** Pointer modes with their commands' titles. */
const POINTER_MODE_COMMANDS: ReadonlyArray<[string, string]> = [
  [ERASER_MODE, 'Eraser: click drawings to delete them'],
  [MEASURE_MODE, 'Measure: drag or click twice'],
  [ZOOM_MODE, 'Zoom in: drag a time range'],
];

/**
 * Creates the core drawing feature: undo/redo, cancel, delete, hide-all,
 * magnet, pointer and pointer mode (eraser, measure, zoom) commands with
 * their fixed hotkeys (configurable ones come from the keymap), and the
 * Objects side panel.
 * @param runtime Runtime.
 * @return Feature.
 */
export function drawingFeature(runtime: TerminalRuntime): WebFeature {
  return {
    manifest: shellManifest(
      'drawing',
      'Drawing',
      'Drawing history, selection and snapping.',
      {
        uiSlots: ['drawing-toolbar', 'side-panel', 'chart-context-menu'],
        removal: {
          notes:
            'Saved drawings stay in storage and reload when the feature returns.',
        },
      }
    ),
    activate(ctx) {
      // These commands change drawings outside React; a new revision tells
      // the toolbar and the object list to re-read.
      const bump = () => void runtime.drawing.revision.update(n => n + 1);
      const store = () =>
        runtime.drawing.stores.get(runtime.selection.get().chartId);
      const commands = [
        {
          id: 'drawing.undo',
          title: 'Undo drawing change',
          run: () => {
            store()?.undo();
            bump();
          },
        },
        {
          id: 'drawing.redo',
          title: 'Redo drawing change',
          run: () => {
            store()?.redo();
            bump();
          },
        },
        {
          id: 'drawing.cancel',
          title: 'Cancel drawing or clear selection',
          run: () => {
            activeController(runtime)?.handleKey('Escape');
          },
        },
        {
          id: 'drawing.delete',
          title: 'Delete selected drawing',
          run: () => {
            activeController(runtime)?.handleKey('Delete');
            bump();
          },
        },
        {
          id: 'drawing.magnet',
          title: 'Toggle magnet snapping to candles',
          run: () => {
            runtime.drawing.magnet.update(on => !on);
          },
        },
        {
          id: 'drawing.hide-all.toggle',
          title: 'Hide or show all drawings',
          // A mode: each drawing keeps its own visibility.
          run: () => void runtime.drawing.hideAll.update(on => !on),
        },
        {
          id: 'drawing.lock-all.toggle',
          title: 'Lock or unlock all drawings',
          // A mode: each drawing keeps its own lock.
          run: () => void runtime.drawing.lockAll.update(on => !on),
        },
        {
          id: 'drawing.stay-in-drawing.toggle',
          title: 'Stay in drawing mode',
          run: () => void runtime.drawing.stayInDrawing.update(on => !on),
        },
        {
          id: 'drawing.remove-all',
          title: 'Remove drawings',
          run: () => {
            const drawings = store();
            if (!drawings) return;
            const removed = removeAllDrawings(drawings);
            activeController(runtime)?.select(null);
            const kept = drawings.get().drawings.length;
            const count = removed.length;
            const message =
              count === 1
                ? kept > 0
                  ? 'Removed {{count}} drawing; {{kept}} locked kept. Undo brings them back.'
                  : 'Removed {{count}} drawing. Undo brings them back.'
                : kept > 0
                  ? 'Removed {{count}} drawings; {{kept}} locked kept. Undo brings them back.'
                  : 'Removed {{count}} drawings. Undo brings them back.';
            runtime.notifier.notify(
              translate(message, 'shell', {count, kept}),
              'info'
            );
            bump();
          },
        },
        {
          id: 'drawing.pointer',
          title: 'Use the pointer',
          run: () => {
            for (const controller of runtime.drawing.controllers.values()) {
              controller.setTool(null);
            }
            runtime.drawing.activeTool.set(null);
          },
        },
        ...POINTER_MODE_COMMANDS.map(([mode, title]) => ({
          id: `drawing.tool.${mode}`,
          title,
          run: () => {
            // Pressing the key of the armed mode again returns to the
            // pointer, like the toolbar button.
            const next =
              runtime.drawing.activeTool.get() === mode ? null : mode;
            runtime.drawing.activeTool.set(next);
            activeController(runtime)?.setTool(next);
          },
        })),
      ];
      for (const command of commands) {
        ctx.commands.register(command);
      }
      bindDefaultHotkeys(
        (combo, id) => ctx.hotkeys.bind(combo, id),
        commands.map(c => c.id)
      );
      /**
       * Renders the object list; it reads the shell runtime, not slot props.
       * @return Element.
       */
      function ObjectsSlot() {
        return createElement(ObjectsPanel, {runtime});
      }
      // The chart last right-clicked, for the context menu's drawing items.
      const menuChart = createStore<string | null>(null);
      const offMenu = ctx.events.on('chart.contextMenu', event => {
        menuChart.set(event.chartId);
      });
      /**
       * Renders the drawing items of the chart context menu.
       * @return Element.
       */
      function MenuSlot() {
        return createElement(RemoveDrawingsMenuItem, {runtime, menuChart});
      }
      const offPanel = ctx.slots.contribute('side-panel', {
        id: 'drawing.objects',
        title: 'Objects',
        order: 40,
        icon: 'shapes',
        view: ObjectsSlot,
      });
      const offItems = ctx.slots.contribute('chart-context-menu', {
        id: 'drawing.context-menu',
        title: 'Drawings',
        order: 20,
        view: MenuSlot,
      });
      return () => {
        offItems();
        offPanel();
        offMenu();
      };
    },
  };
}

/**
 * Creates a removable feature for one drawing tool: it registers the tool
 * and its command (the keymap gives the command its shortcut), and disarms
 * the tool when removed.
 * @param runtime Runtime.
 * @param tool Tool plugin.
 * @return Feature.
 */
export function toolFeature(
  runtime: TerminalRuntime,
  tool: ToolPlugin
): WebFeature {
  const id = `drawing.tool.${tool.manifest.id}`;
  return {
    manifest: shellManifest(
      id,
      tool.manifest.displayName,
      `${tool.manifest.displayName} drawing tool.`,
      {
        uiSlots: ['drawing-toolbar'],
        dependencies: ['drawing'],
        removal: {
          notes: `Saved ${tool.manifest.displayName.toLowerCase()} drawings are kept and shown as unsupported placeholders until the tool returns.`,
        },
      }
    ),
    activate(ctx) {
      const unregister = runtime.tools.register(tool);
      // Hidden aliases only open stored drawings: nothing arms them.
      if (!tool.manifest.hidden) {
        ctx.commands.register({
          id,
          title: `Draw ${tool.manifest.displayName.toLowerCase()}`,
          run: () => {
            runtime.drawing.activeTool.set(tool.manifest.id);
            activeController(runtime)?.setTool(tool.manifest.id);
          },
        });
      }
      return () => {
        if (runtime.drawing.activeTool.get() === tool.manifest.id) {
          runtime.drawing.activeTool.set(null);
        }
        unregister();
      };
    },
  };
}

/**
 * Creates one tool feature per registered drawing tool (first-party,
 * reference and the hidden aliases of replaced reference kinds).
 * @param runtime Runtime.
 * @return Features, in the tools' registry order.
 */
export function toolFeatures(runtime: TerminalRuntime): WebFeature[] {
  return TERMINAL_TOOLS.map(tool => toolFeature(runtime, tool));
}
