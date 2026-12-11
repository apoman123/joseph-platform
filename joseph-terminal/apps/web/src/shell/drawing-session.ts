/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The parts of a chart's drawing controller options that
 * come from the shared drawing session: the selection it reports, the
 * hide-all, lock-all and stay-in-drawing modes, and the user's default
 * look for new drawings.
 */

import type {DrawingControllerOptions} from '@joseph/drawing-core';
import type {TerminalRuntime} from '../composition/runtime';

/**
 * Returns the session-backed controller options of one chart.
 * @param runtime Runtime.
 * @param chartId Chart id.
 * @return Options to spread into `DrawingControllerOptions`.
 */
export function drawingSessionOptions(
  runtime: TerminalRuntime,
  chartId: string
): Pick<
  DrawingControllerOptions,
  | 'onSelectionChange'
  | 'hideAll'
  | 'lockAll'
  | 'stickyTools'
  | 'newDrawingDefaults'
> {
  return {
    onSelectionChange: (drawingId, ids) => {
      const current = runtime.drawing.selection.get();
      if (drawingId) {
        runtime.drawing.selection.set({chartId, drawingId, ids});
      } else if (current?.chartId === chartId) {
        runtime.drawing.selection.set(null);
      }
    },
    hideAll: () => runtime.drawing.hideAll.get(),
    lockAll: () => runtime.drawing.lockAll.get(),
    stickyTools: () => runtime.drawing.stayInDrawing.get(),
    newDrawingDefaults: toolId => runtime.drawing.templates.defaultFor(toolId),
  };
}

/**
 * Returns the ids of the drawings selected on a chart.
 * @param selection Session selection.
 * @param chartId Chart id.
 * @return Ids (the primary last); empty when the selection is elsewhere.
 */
export function selectedIdsOn(
  selection: {
    chartId: string;
    drawingId: string;
    ids?: readonly string[];
  } | null,
  chartId: string
): readonly string[] {
  if (!selection || selection.chartId !== chartId) return [];
  return selection.ids && selection.ids.length > 0
    ? selection.ids
    : [selection.drawingId];
}
