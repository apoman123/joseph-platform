/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Workspace files in the desktop app: the import and export
 * commands use the native dialogs, files the shell opens reach the
 * Terminal's importer (drawings included), and the `joseph://` link
 * command; the browser keeps its download and web link.
 */

import type {DrawingDocument} from '@joseph/contracts';
import {DrawingRepository} from '@joseph/drawing-core';
import {
  createDefaultWorkspace,
  decodeShareLink,
  exportWorkspaceFile,
  parseWorkspaceFile,
} from '@joseph/terminal-shell';
import {afterEach, beforeEach, describe, expect, it, vi} from 'vitest';
import {
  DesktopBridge,
  type DesktopInvoke,
} from '../../composition/desktop-bridge';
import {createRuntime, type TerminalRuntime} from '../../composition/runtime';
import {chartToolsFeature} from './chart-tools-feature';
import {workspaceFeature} from './shell-features';
import {
  WORKSPACE_FILE_NAME,
  exportedMessage,
  installDesktopImporter,
} from './workspace-files';

/** DEMO configuration. */
const DEMO = {
  marketApiUrl: null,
  marketWsUrl: null,
  executionApiUrl: null,
  executionWsUrl: null,
  devToken: null,
  demo: true,
};

const BTC = 'mock:perp:BTCUSD';
const ETH = 'mock:perp:ETHUSD';

/**
 * Builds a horizontal line drawing.
 * @param id Drawing id.
 * @param instrumentId Instrument.
 * @return Document.
 */
function drawing(id: string, instrumentId: string): DrawingDocument {
  return {
    schema_version: 1,
    drawing_id: id,
    tool_id: 'trendline',
    tool_version: 1,
    instrument_id: instrumentId,
    timeframe: null,
    anchors: [
      {time_ms: 1_000, price: '100'},
      {time_ms: 2_000, price: '110'},
    ],
    style: {color: '#e66fd2', line_width: 1, line_style: 'solid'},
    text: null,
    props: {},
    locked: false,
    visible: true,
    z_index: 0,
    created_at_ms: 1,
    updated_at_ms: 1,
  };
}

/**
 * Builds a format 2 file (workspace on ETH plus one ETH drawing).
 * @return File text.
 */
function envelope(): string {
  const workspace = createDefaultWorkspace({
    workspaceId: 'from-file',
    instrumentId: ETH,
    timeframe: '1h',
    nowMs: 1,
  });
  return exportWorkspaceFile(
    workspace,
    [{instrument_id: ETH, drawings: [drawing('e', ETH)]}],
    1
  );
}

/**
 * Returns the toast messages shown so far.
 * @param runtime Runtime.
 * @return Messages with their tone.
 */
function toasts(runtime: TerminalRuntime): Array<[string, string]> {
  return runtime.toasts.get().map(t => [t.tone, t.message]);
}

/**
 * Builds a desktop bridge whose commands answer from a table.
 * @param answers Result per command; a function is called with the args.
 * @return Bridge and the recorded transport.
 */
function desktopAnswering(
  answers: Record<string, (args?: Record<string, unknown>) => unknown>
): {bridge: DesktopBridge; invoke: ReturnType<typeof vi.fn<DesktopInvoke>>} {
  const invoke = vi.fn<DesktopInvoke>(async (command, args) => {
    const answer = answers[command];
    if (!answer) throw new Error(`unexpected command ${command}`);
    return answer(args);
  });
  const info = {
    platform: 'macos',
    version: '1',
    primary_modifier: 'Cmd',
    keeps_browser_reserved_keys: true,
  } as const;
  return {bridge: new DesktopBridge(info, invoke), invoke};
}

/**
 * Creates a runtime with the workspace and chart tools features active.
 * @param desktop Desktop bridge, or null for a browser.
 * @return Runtime.
 */
async function activeRuntime(
  desktop: DesktopBridge | null
): Promise<TerminalRuntime> {
  const runtime = createRuntime(
    rt => [workspaceFeature(rt), chartToolsFeature(rt)],
    DEMO,
    {desktop}
  );
  await runtime.registry.activateAll();
  return runtime;
}

/**
 * Returns the ids of a runtime's drawings saved for an instrument.
 * @param runtime Runtime.
 * @param instrumentId Instrument.
 * @return Drawing ids.
 */
function savedDrawings(
  runtime: TerminalRuntime,
  instrumentId: string
): string[] {
  return new DrawingRepository(
    runtime.storage,
    runtime.workspace.get().workspace_id
  )
    .load(instrumentId)
    .drawings.map(d => d.drawing_id);
}

describe('workspace files in the desktop app', () => {
  beforeEach(() => {
    localStorage.clear();
  });
  afterEach(() => {
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  });

  it('imports a file from the native open dialog, drawings included', async () => {
    const {bridge, invoke} = desktopAnswering({
      workspace_import: () => ({format: 2, text: envelope()}),
    });
    const runtime = await activeRuntime(bridge);
    const click = vi.spyOn(HTMLInputElement.prototype, 'click');
    await runtime.commands.execute('workspace.import');
    expect(click).not.toHaveBeenCalled();
    expect(invoke).toHaveBeenCalledWith('workspace_import');
    expect(runtime.workspace.get().charts[0]?.instrument_id).toBe(ETH);
    expect(savedDrawings(runtime, ETH)).toEqual(['e']);
    expect(toasts(runtime)).toEqual([
      [
        'success',
        'Imported the workspace and 1 drawing on 1 instrument; they replace the drawings saved for that instrument.',
      ],
    ]);
  });

  it('does nothing when the open dialog is cancelled', async () => {
    const {bridge} = desktopAnswering({workspace_import: () => null});
    const runtime = await activeRuntime(bridge);
    const before = runtime.workspace.get();
    await runtime.commands.execute('workspace.import');
    expect(runtime.workspace.get()).toBe(before);
    expect(toasts(runtime)).toEqual([]);
  });

  it('reports a file the shell or the Terminal refuses', async () => {
    const answers = [
      () => Promise.reject(new Error('The file is larger than 2 MB')),
      () => ({
        format: 2,
        text: '{"format":"joseph.workspace-export","schema_version":2}',
      }),
    ];
    const {bridge} = desktopAnswering({
      workspace_import: () => answers.shift()?.(),
    });
    const runtime = await activeRuntime(bridge);
    await runtime.commands.execute('workspace.import');
    await runtime.commands.execute('workspace.import');
    const messages = toasts(runtime);
    expect(messages[0]).toEqual([
      'error',
      'The workspace couldn’t be imported: The file is larger than 2 MB',
    ]);
    expect(messages[1]?.[0]).toBe('error');
    expect(messages[1]?.[1]).toMatch(/^The workspace couldn’t be imported: ./);
    expect(runtime.workspace.get().charts[0]?.instrument_id).toBe(BTC);
  });

  it('exports through the native save dialog with the suggested name', async () => {
    let written = '';
    const answers: unknown[] = ['/Users/me/joseph-workspace.json', null];
    const {bridge, invoke} = desktopAnswering({
      workspace_export: args => {
        written = String(args?.text);
        return answers.shift();
      },
    });
    const runtime = await activeRuntime(bridge);
    new DrawingRepository(
      runtime.storage,
      runtime.workspace.get().workspace_id
    ).save(BTC, {drawings: [drawing('a', BTC)], opaque: []});
    const download = vi.spyOn(HTMLAnchorElement.prototype, 'click');
    await runtime.commands.execute('workspace.export');
    expect(download).not.toHaveBeenCalled();
    expect(invoke).toHaveBeenCalledWith('workspace_export', {
      text: written,
      fileName: WORKSPACE_FILE_NAME,
    });
    const parsed = parseWorkspaceFile(written, 1);
    expect(parsed.ok && parsed.drawings).toEqual([
      expect.objectContaining({instrument_id: BTC}),
    ]);
    expect(toasts(runtime)).toEqual([
      [
        'success',
        'Workspace saved to /Users/me/joseph-workspace.json with 1 drawing on 1 instrument.',
      ],
    ]);
    // Cancelled: no toast.
    await runtime.commands.execute('workspace.export');
    expect(toasts(runtime)).toHaveLength(1);
  });

  it('reports a failed save', async () => {
    const {bridge} = desktopAnswering({
      workspace_export: () => Promise.reject(new Error('Permission denied')),
    });
    const runtime = await activeRuntime(bridge);
    await runtime.commands.execute('workspace.export');
    expect(toasts(runtime)).toEqual([
      ['error', 'The workspace couldn’t be exported: Permission denied'],
    ]);
  });

  it('copies a joseph:// link with the same token as the web link', async () => {
    const writeText = vi.fn(async (text: string) => void text);
    vi.stubGlobal('navigator', {clipboard: {writeText}});
    const {bridge} = desktopAnswering({});
    const runtime = await activeRuntime(bridge);
    await runtime.commands.execute('workspace.share');
    await runtime.commands.execute('workspace.shareDesktop');
    const [web, desktop] = writeText.mock.calls.map(call => String(call[0]));
    const webToken = /#ws=([A-Za-z0-9_-]+)$/.exec(web ?? '')?.[1];
    expect(webToken).toBeTruthy();
    expect(desktop).toBe(`joseph://open?ws=${webToken}`);
    const decoded = decodeShareLink(webToken ?? '', 1);
    expect(decoded.ok).toBe(true);
    expect(toasts(runtime)[1]?.[1]).toMatch(/^Desktop link copied/);
  });

  it('keeps the browser download and offers no joseph:// command', async () => {
    const runtime = await activeRuntime(null);
    const revoke = vi.fn();
    // jsdom has no object URLs; a subclass supplies them for this test.
    vi.stubGlobal(
      'URL',
      Object.assign(class extends URL {}, {
        createObjectURL: () => 'blob:x',
        revokeObjectURL: revoke,
      })
    );
    const download = vi
      .spyOn(HTMLAnchorElement.prototype, 'click')
      .mockReturnValue();
    await runtime.commands.execute('workspace.export');
    expect(download).toHaveBeenCalledTimes(1);
    expect(revoke).toHaveBeenCalledWith('blob:x');
    expect(toasts(runtime)).toEqual([
      ['success', 'Workspace exported (no drawings to include).'],
    ]);
    expect(
      runtime.commands.list().some(c => c.id === 'workspace.shareDesktop')
    ).toBe(false);
    const click = vi
      .spyOn(HTMLInputElement.prototype, 'click')
      .mockReturnValue();
    await runtime.commands.execute('workspace.import');
    expect(click).toHaveBeenCalledTimes(1);
  });
});

describe('the desktop importer hook', () => {
  beforeEach(() => {
    localStorage.clear();
  });

  it('imports files the shell opens, drawings included', () => {
    const runtime = createRuntime(() => [], DEMO, {desktop: null});
    const host: Pick<Window, '__JOSEPH_DESKTOP_IMPORT__'> = {};
    const remove = installDesktopImporter(runtime, host);
    host.__JOSEPH_DESKTOP_IMPORT__?.(envelope());
    expect(runtime.workspace.get().charts[0]?.instrument_id).toBe(ETH);
    expect(savedDrawings(runtime, ETH)).toEqual(['e']);
    expect(toasts(runtime)[0]?.[0]).toBe('success');
    host.__JOSEPH_DESKTOP_IMPORT__?.('not json');
    expect(toasts(runtime)[1]?.[0]).toBe('error');
    remove();
    expect(host.__JOSEPH_DESKTOP_IMPORT__).toBeUndefined();
  });

  it('leaves a newer importer in place when removed', () => {
    const runtime = createRuntime(() => [], DEMO, {desktop: null});
    const host: Pick<Window, '__JOSEPH_DESKTOP_IMPORT__'> = {};
    const remove = installDesktopImporter(runtime, host);
    const other = vi.fn();
    host.__JOSEPH_DESKTOP_IMPORT__ = other;
    remove();
    expect(host.__JOSEPH_DESKTOP_IMPORT__).toBe(other);
  });

  it('works on window, where the shell looks for it', () => {
    const runtime = createRuntime(() => [], DEMO, {desktop: null});
    const remove = installDesktopImporter(runtime, window);
    expect(typeof window.__JOSEPH_DESKTOP_IMPORT__).toBe('function');
    remove();
    expect('__JOSEPH_DESKTOP_IMPORT__' in window).toBe(false);
  });
});

describe('exportedMessage', () => {
  it('names the path on desktop and keeps the browser wording', () => {
    const file = {text: '', drawings: 3, instruments: 2, omitted: 1};
    expect(exportedMessage(file)).toBe(
      'Workspace exported with 3 drawings on 2 instruments. 1 beyond the file limits stayed in this browser.'
    );
    expect(exportedMessage(file, 'C:\\ws.json')).toBe(
      'Workspace saved to C:\\ws.json with 3 drawings on 2 instruments. 1 beyond the file limits stayed in this app.'
    );
  });
});
