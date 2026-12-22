/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Workspace files: applying an imported file (layout and
 * drawings), building the export file, and the desktop app's native open
 * and save dialogs and importer hook (`window.__JOSEPH_DESKTOP_IMPORT__`).
 */

import {DrawingRepository, readImportedDrawings} from '@joseph/drawing-core';
import type {Notifier} from '@joseph/feature-registry';
import {
  exportWorkspaceFile,
  parseWorkspaceFile,
  type WorkspaceFileParseResult,
} from '@joseph/terminal-shell';
import type {
  DesktopBridge,
  DesktopImporter,
} from '../../composition/desktop-bridge';
import type {TerminalRuntime} from '../../composition/runtime';
import {translate} from '@joseph/i18n';

/**
 * Applies a parsed workspace file: restores its drawings (each instrument
 * in the file replaces its stored drawings; other instruments keep theirs),
 * replaces the layout, and reloads drawings on open charts whose
 * instrument does not change (charts that switch instrument load the
 * restored drawings themselves).
 * @param runtime Runtime.
 * @param result Parsed file.
 * @return Notification text.
 */
export function importWorkspaceFile(
  runtime: TerminalRuntime,
  result: Extract<WorkspaceFileParseResult, {ok: true}>
): string {
  const current = runtime.workspace.get();
  const workspaceId = current.workspace_id;
  const repository = new DrawingRepository(
    runtime.storage,
    runtime.drawingNamespace,
    runtime.tools
  );
  const imported = result.drawings
    ? readImportedDrawings(result.drawings, {tools: runtime.tools})
    : null;
  if (imported) repository.restore(imported.collections);
  const before = new Map(
    current.charts.map(c => [c.chart_id, c.instrument_id])
  );
  // Keep this browser's workspace id: drawings and settings are stored
  // under it, not under the id in the file.
  runtime.dispatch({
    type: 'replace',
    workspace: {...result.workspace, workspace_id: workspaceId},
  });
  if (imported && imported.collections.length > 0) {
    const restored = new Set(imported.collections.map(c => c.instrumentId));
    const after = runtime.workspace.get();
    for (const [chartId, store] of runtime.drawing.stores) {
      const chart = after.charts.find(c => c.chart_id === chartId);
      if (
        !chart ||
        before.get(chartId) !== chart.instrument_id ||
        !restored.has(chart.instrument_id)
      ) {
        continue;
      }
      if (runtime.drawing.selection.get()?.chartId === chartId) {
        runtime.drawing.selection.set(null);
      }
      store.reset(repository.load(chart.instrument_id));
    }
    // Views keyed on the revision (such as the object list) re-read.
    runtime.drawing.revision.update(n => n + 1);
  }
  const upgraded = result.migrated
    ? translate(' (upgraded from an older format)')
    : '';
  if (!imported) {
    return (
      translate('Imported the workspace') +
      upgraded +
      translate(
        '. The file has no drawings, so your drawings were not changed.'
      )
    );
  }
  const count = imported.drawings;
  const instruments = imported.collections.length;
  const kept =
    imported.opaque > 0
      ? ` ${
          imported.opaque === 1
            ? translate(
                '{{count}} drawing from a newer version was kept as unsupported.',
                'shell',
                {count: imported.opaque}
              )
            : translate(
                '{{count}} drawings from a newer version were kept as unsupported.',
                'shell',
                {count: imported.opaque}
              )
        }`
      : '';
  const dropped =
    imported.dropped > 0
      ? ` ${
          imported.dropped === 1
            ? translate('{{count}} unreadable entry was skipped.', 'shell', {
                count: imported.dropped,
              })
            : translate('{{count}} unreadable entries were skipped.', 'shell', {
                count: imported.dropped,
              })
        }`
      : '';
  return (
    translate('Imported the workspace') +
    upgraded +
    translate(
      ' and {{count}} {{drawing}} on {{instruments}} {{instrumentWord}}; they replace the drawings saved for {{target}}.',
      'shell',
      {
        count,
        drawing: count === 1 ? translate('drawing') : translate('drawings'),
        instruments,
        instrumentWord:
          instruments === 1
            ? translate('instrument')
            : translate('instruments'),
        target:
          instruments === 1
            ? translate('that instrument')
            : translate('those instruments'),
      }
    ) +
    kept +
    dropped
  );
}

/** Outcome of importing workspace file text. */
export interface WorkspaceImportOutcome {
  /** Whether the file was imported. */
  ok: boolean;
  /** Notification text. */
  message: string;
}

/**
 * Parses workspace file text (any format the Terminal reads, including the
 * export envelope with drawings) and applies it.
 * @param runtime Runtime.
 * @param text File text.
 * @return Outcome with the notification text.
 */
export function importWorkspaceText(
  runtime: TerminalRuntime,
  text: string
): WorkspaceImportOutcome {
  const result = parseWorkspaceFile(text, Date.now());
  if (!result.ok) {
    return {
      ok: false,
      message: translate(
        'The workspace couldn’t be imported: {{error}}',
        'shell',
        {
          error: result.error,
        }
      ),
    };
  }
  return {ok: true, message: importWorkspaceFile(runtime, result)};
}

/**
 * Shows an import outcome.
 * @param notifier Toasts.
 * @param outcome Import outcome.
 */
export function notifyImport(
  notifier: Notifier,
  outcome: WorkspaceImportOutcome
): void {
  notifier.notify(outcome.message, outcome.ok ? 'success' : 'error');
}

/** Suggested name of an exported workspace file. */
export const WORKSPACE_FILE_NAME = 'joseph-workspace.json';

/** An export file and what it holds. */
export interface WorkspaceExport {
  /** File text (the `joseph.workspace-export` envelope). */
  text: string;
  /** Drawings included. */
  drawings: number;
  /** Instruments with drawings included. */
  instruments: number;
  /** Drawings left out by the file limits. */
  omitted: number;
}

/**
 * Builds the export file: the workspace and the saved drawings of every
 * instrument in it.
 * @param runtime Runtime.
 * @return Export file.
 */
export function buildWorkspaceExport(
  runtime: TerminalRuntime
): WorkspaceExport {
  const workspace = runtime.workspace.get();
  // Pending chart edits go into the file too.
  runtime.drawing.shared.flush();
  const drawings = new DrawingRepository(
    runtime.storage,
    runtime.drawingNamespace,
    runtime.tools
  ).exportAll();
  return {
    text: exportWorkspaceFile(workspace, drawings.collections, Date.now()),
    drawings: drawings.drawings,
    instruments: drawings.collections.length,
    omitted: drawings.omitted,
  };
}

/**
 * Returns the notification for a finished export.
 * @param file Export file.
 * @param path Path the desktop app saved it to; omitted for a browser
 *     download.
 * @return Notification text.
 */
export function exportedMessage(file: WorkspaceExport, path?: string): string {
  const lead =
    path === undefined
      ? translate('Workspace exported')
      : translate('Workspace saved to {{path}}', 'shell', {path});
  const {drawings: count, instruments, omitted} = file;
  if (count === 0) return `${lead} ${translate('(no drawings to include).')}`;
  const left =
    omitted > 0
      ? ` ${translate(
          '{{count}} beyond the file limits stayed in this {{place}}.',
          'shell',
          {
            count: omitted,
            place: path === undefined ? translate('browser') : translate('app'),
          }
        )}`
      : '';
  return (
    lead +
    translate(
      ' with {{count}} {{drawing}} on {{instruments}} {{instrumentWord}}.',
      'shell',
      {
        count,
        drawing: count === 1 ? translate('drawing') : translate('drawings'),
        instruments,
        instrumentWord:
          instruments === 1
            ? translate('instrument')
            : translate('instruments'),
      }
    ) +
    left
  );
}

/**
 * Returns an error's message, or an empty string.
 * @param error Thrown value.
 * @return Message.
 */
function messageOf(error: unknown): string {
  return error instanceof Error ? error.message : '';
}

/**
 * Imports a workspace file the user picks in the desktop app's native open
 * dialog. Cancelling does nothing.
 * @param runtime Runtime.
 * @param desktop Desktop bridge.
 * @param notifier Toasts.
 * @return Resolves once the file is imported or refused.
 */
export async function importWorkspaceFromDesktop(
  runtime: TerminalRuntime,
  desktop: DesktopBridge,
  notifier: Notifier
): Promise<void> {
  let file;
  try {
    file = await desktop.importWorkspace();
  } catch (error: unknown) {
    notifier.notify(
      translate('The workspace couldn’t be imported: {{error}}', 'shell', {
        error: messageOf(error) || translate('the file could not be read'),
      }),
      'error'
    );
    return;
  }
  if (file) notifyImport(notifier, importWorkspaceText(runtime, file.text));
}

/**
 * Saves the export file through the desktop app's native save dialog.
 * Cancelling does nothing.
 * @param runtime Runtime.
 * @param desktop Desktop bridge.
 * @param notifier Toasts.
 * @return Resolves once the file is saved or the save failed.
 */
export async function exportWorkspaceToDesktop(
  runtime: TerminalRuntime,
  desktop: DesktopBridge,
  notifier: Notifier
): Promise<void> {
  const file = buildWorkspaceExport(runtime);
  let path;
  try {
    path = await desktop.exportWorkspace(file.text, WORKSPACE_FILE_NAME);
  } catch (error: unknown) {
    notifier.notify(
      translate('The workspace couldn’t be exported: {{error}}', 'shell', {
        error: messageOf(error) || translate('the file could not be written'),
      }),
      'error'
    );
    return;
  }
  if (path !== null) notifier.notify(exportedMessage(file, path), 'success');
}

/**
 * Registers the Terminal's importer for files the desktop app opens (tray,
 * launch argument, LAN handoff), so they keep their drawings instead of
 * arriving as a `#ws=` share link.
 * @param runtime Main runtime.
 * @param host Page globals (`window`).
 * @return Removes the importer if it is still the registered one.
 */
export function installDesktopImporter(
  runtime: TerminalRuntime,
  host: Pick<Window, '__JOSEPH_DESKTOP_IMPORT__'>
): () => void {
  const importer: DesktopImporter = text =>
    void notifyImport(runtime.notifier, importWorkspaceText(runtime, text));
  host.__JOSEPH_DESKTOP_IMPORT__ = importer;
  return () => {
    if (host.__JOSEPH_DESKTOP_IMPORT__ === importer) {
      delete host.__JOSEPH_DESKTOP_IMPORT__;
    }
  };
}
