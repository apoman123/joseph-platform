/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Unit tests of the MCP control surface: the terminal
 * snapshot, every bounded browser action of `applyTerminalAction` with
 * its contract validation, and the DEMO settings panel.
 */

import {render, screen} from '@testing-library/react';
import type {ChartPort} from '@joseph/chart-core';
import type {ScriptResult} from '@joseph/contracts';
import {
  createDrawing,
  createCommand,
  DrawingStore,
  setDrawingFlags,
} from '@joseph/drawing-core';
import {
  activeChart,
  defaultStudyStyle,
  exportWorkspaceFile,
  type ReplayState,
  type StudyState,
} from '@joseph/terminal-shell';
import {describe, expect, it} from 'vitest';
import {composeFeatures} from '../composition/features';
import {createRuntime, type TerminalRuntime} from '../composition/runtime';
import {applyTerminalAction, McpControl, terminalSnapshot} from './mcp-control';
import {pythonState} from './python-state';

/** DEMO configuration. */
const DEMO = {
  marketApiUrl: null,
  marketWsUrl: null,
  executionApiUrl: null,
  executionWsUrl: null,
  devToken: null,
  demo: true,
};

/** Palette used for new drawings. */
const PALETTE = {
  user: '#e66fd2',
  text: '#8fa5b3',
  bid: '#3cc79a',
  ask: '#f0645a',
  background: '#0e1c25',
  fontFamily: 'Archivo',
};

/**
 * Creates and activates a DEMO runtime.
 * @return Runtime.
 */
async function demoRuntime(): Promise<TerminalRuntime> {
  window.localStorage.clear();
  const runtime = createRuntime(composeFeatures, DEMO);
  await runtime.registry.activateAll();
  return runtime;
}

/**
 * Mounts a drawing store on the active chart and returns it.
 * @param runtime Runtime whose active chart gets the store.
 * @return Store of the active chart.
 */
function storeForActiveChart(runtime: TerminalRuntime): DrawingStore {
  const chart = activeChart(runtime.workspace.get());
  const store = new DrawingStore();
  runtime.drawing.stores.set(chart.chart_id, store);
  return store;
}

/**
 * Builds one drawing document on the active chart's instrument.
 * @param runtime Runtime providing the tool and the instrument.
 * @param drawingId Id the document carries.
 * @return Drawing document.
 * @throws Error When no drawing tool is registered.
 */
function drawingOnActiveChart(
  runtime: TerminalRuntime,
  drawingId: string
): ReturnType<typeof createDrawing> {
  const chart = activeChart(runtime.workspace.get());
  const tool = runtime.tools.list()[0];
  if (!tool) throw new Error('no drawing tools registered');
  return createDrawing({
    toolId: tool.manifest.id,
    toolVersion: tool.manifest.version,
    instrumentId: chart.instrument_id,
    timeframe: null,
    anchors: Array.from({length: tool.manifest.anchorCount}, (_unused, i) => ({
      time_ms: Date.now() + i * 60_000,
      price: '100',
    })),
    style: tool.defaultStyle(PALETTE),
    props: tool.defaultProps?.(),
    zIndex: 1,
    nowMs: Date.now(),
    newId: () => drawingId,
  });
}

describe('terminalSnapshot', () => {
  it('describes the workspace, commands, tools and bounded operations', async () => {
    const runtime = await demoRuntime();
    const snapshot = terminalSnapshot(runtime);
    expect(snapshot.workspace).toEqual(runtime.workspace.get());
    expect(snapshot.theme).toBe(runtime.theme.get());
    expect((snapshot.commands as unknown[]).length).toBeGreaterThan(0);
    expect(snapshot.operations).toContain('command');
    expect(snapshot.operations).toContain('screenshot');
    expect(typeof snapshot.generated_at_ms).toBe('number');
  });
});

describe('applyTerminalAction commands', () => {
  it('rejects an unknown command id', async () => {
    const runtime = await demoRuntime();
    await expect(
      applyTerminalAction(runtime, {
        operation: 'command',
        command_id: 'no.such.command',
        arguments: {},
      })
    ).rejects.toThrow('Choose an exact command id');
  });

  it('rejects gesture-bound export and share commands', async () => {
    const runtime = await demoRuntime();
    await expect(
      applyTerminalAction(runtime, {
        operation: 'command',
        command_id: 'workspace.export',
        arguments: {},
      })
    ).rejects.toThrow('clipboard and downloads require a user gesture');
  });

  it('rejects pop-out and permission commands', async () => {
    const runtime = await demoRuntime();
    runtime.commands.register({
      id: 'test.popout.view',
      title: 'Test pop-out',
      run: () => undefined,
    });
    await expect(
      applyTerminalAction(runtime, {
        operation: 'command',
        command_id: 'test.popout.view',
        arguments: {},
      })
    ).rejects.toThrow('explicit user gesture');
  });

  it('runs a registered command and reports the new state', async () => {
    const runtime = await demoRuntime();
    let runs = 0;
    runtime.commands.register({
      id: 'test.mcp.command',
      title: 'Test MCP command',
      run: () => {
        runs += 1;
      },
    });
    const result = await applyTerminalAction(runtime, {
      operation: 'command',
      command_id: 'test.mcp.command',
      arguments: {},
    });
    expect(runs).toBe(1);
    expect(result).toMatchObject({ok: true});
  });
});

describe('applyTerminalAction theme', () => {
  it('rejects a theme outside light and dark', async () => {
    const runtime = await demoRuntime();
    await expect(
      applyTerminalAction(runtime, {
        operation: 'theme',
        arguments: {theme: 'sepia'},
      })
    ).rejects.toThrow('theme must be light or dark.');
  });

  it('applies a valid theme', async () => {
    const runtime = await demoRuntime();
    await applyTerminalAction(runtime, {
      operation: 'theme',
      arguments: {theme: 'light'},
    });
    expect(runtime.theme.get()).toBe('light');
  });
});

describe('applyTerminalAction replay', () => {
  /**
   * Returns the active chart id of a runtime.
   * @param runtime Runtime.
   * @return Chart id.
   */
  function chartId(runtime: TerminalRuntime): string {
    return activeChart(runtime.workspace.get()).chart_id;
  }

  it('rejects an invalid replay state', async () => {
    const runtime = await demoRuntime();
    await expect(
      applyTerminalAction(runtime, {
        operation: 'replay',
        arguments: {
          chart_id: chartId(runtime),
          state: {phase: 'bogus', cursorMs: null, speed: 1},
        },
      })
    ).rejects.toThrow('state requires phase');
    await expect(
      applyTerminalAction(runtime, {
        operation: 'replay',
        arguments: {
          chart_id: chartId(runtime),
          state: {phase: 'playing', cursorMs: null, speed: 3},
        },
      })
    ).rejects.toThrow('state requires phase');
  });

  it('applies a valid state and exits on null', async () => {
    const runtime = await demoRuntime();
    const id = chartId(runtime);
    const state: ReplayState = {phase: 'playing', cursorMs: 1234, speed: 2};
    await applyTerminalAction(runtime, {
      operation: 'replay',
      arguments: {chart_id: id, state},
    });
    expect(runtime.replay.get()[id]).toEqual(state);
    await applyTerminalAction(runtime, {
      operation: 'replay',
      arguments: {chart_id: id, state: null},
    });
    expect(runtime.replay.get()[id]).toBeUndefined();
  });
});

describe('applyTerminalAction drawing', () => {
  it('rejects drawing on an unmounted chart', async () => {
    const runtime = await demoRuntime();
    await expect(
      applyTerminalAction(runtime, {
        operation: 'drawing',
        arguments: {chart_id: 'ghost-chart', action: 'undo'},
      })
    ).rejects.toThrow('not mounted');
  });

  it('undoes and redoes the chart history', async () => {
    const runtime = await demoRuntime();
    const chart = activeChart(runtime.workspace.get());
    const store = storeForActiveChart(runtime);
    const doc = drawingOnActiveChart(runtime, 'd-1');
    store.execute(createCommand(doc));
    await applyTerminalAction(runtime, {
      operation: 'drawing',
      arguments: {chart_id: chart.chart_id, action: 'undo'},
    });
    expect(store.get().drawings).toHaveLength(0);
    await applyTerminalAction(runtime, {
      operation: 'drawing',
      arguments: {chart_id: chart.chart_id, action: 'redo'},
    });
    expect(store.get().drawings).toHaveLength(1);
  });

  it('selects an existing drawing and rejects unknown ids', async () => {
    const runtime = await demoRuntime();
    const chart = activeChart(runtime.workspace.get());
    const store = storeForActiveChart(runtime);
    const doc = drawingOnActiveChart(runtime, 'd-1');
    store.execute(createCommand(doc));
    await applyTerminalAction(runtime, {
      operation: 'drawing',
      arguments: {
        chart_id: chart.chart_id,
        action: 'select',
        drawing_id: doc.drawing_id,
      },
    });
    await expect(
      applyTerminalAction(runtime, {
        operation: 'drawing',
        arguments: {
          chart_id: chart.chart_id,
          action: 'select',
          drawing_id: 'x',
        },
      })
    ).rejects.toThrow('Choose an existing drawing_id or null.');
  });

  it('deletes an owned drawing and guards locked ones', async () => {
    const runtime = await demoRuntime();
    const chart = activeChart(runtime.workspace.get());
    const store = storeForActiveChart(runtime);
    const doc = drawingOnActiveChart(runtime, 'd-1');
    store.execute(createCommand(doc));
    expect(
      setDrawingFlags(store, doc.drawing_id, {locked: true}, Date.now())
    ).toBe(true);
    await expect(
      applyTerminalAction(runtime, {
        operation: 'drawing',
        arguments: {
          chart_id: chart.chart_id,
          action: 'delete',
          drawing_id: doc.drawing_id,
        },
      })
    ).rejects.toThrow('Unlock the drawing before deleting it.');
    setDrawingFlags(store, doc.drawing_id, {locked: false}, Date.now());
    await applyTerminalAction(runtime, {
      operation: 'drawing',
      arguments: {
        chart_id: chart.chart_id,
        action: 'delete',
        drawing_id: doc.drawing_id,
      },
    });
    expect(store.find(doc.drawing_id)).toBeUndefined();
    await expect(
      applyTerminalAction(runtime, {
        operation: 'drawing',
        arguments: {
          chart_id: chart.chart_id,
          action: 'delete',
          drawing_id: 'x',
        },
      })
    ).rejects.toThrow('Owned chart drawing not found.');
  });

  it('creates, updates and validates drawing documents', async () => {
    const runtime = await demoRuntime();
    const chart = activeChart(runtime.workspace.get());
    const store = storeForActiveChart(runtime);
    const doc = drawingOnActiveChart(runtime, 'd-1');
    await applyTerminalAction(runtime, {
      operation: 'drawing',
      arguments: {chart_id: chart.chart_id, action: 'create', document: doc},
    });
    expect(store.find(doc.drawing_id)).toBeDefined();
    await expect(
      applyTerminalAction(runtime, {
        operation: 'drawing',
        arguments: {chart_id: chart.chart_id, action: 'create', document: doc},
      })
    ).rejects.toThrow('Drawing id already exists.');
    const updated = {...doc, updated_at_ms: doc.updated_at_ms + 1000};
    await applyTerminalAction(runtime, {
      operation: 'drawing',
      arguments: {
        chart_id: chart.chart_id,
        action: 'update',
        document: updated,
      },
    });
    expect(store.find(doc.drawing_id)).toBeDefined();
    await expect(
      applyTerminalAction(runtime, {
        operation: 'drawing',
        arguments: {
          chart_id: chart.chart_id,
          action: 'update',
          document: {...updated, drawing_id: 'missing'},
        },
      })
    ).rejects.toThrow('Drawing not found.');
  });

  it('rejects foreign instruments and unknown actions', async () => {
    const runtime = await demoRuntime();
    const chart = activeChart(runtime.workspace.get());
    storeForActiveChart(runtime);
    const doc = drawingOnActiveChart(runtime, 'd-1');
    await expect(
      applyTerminalAction(runtime, {
        operation: 'drawing',
        arguments: {
          chart_id: chart.chart_id,
          action: 'create',
          document: {...doc, instrument_id: 'wrong:instrument'},
        },
      })
    ).rejects.toThrow('valid drawing for the selected chart instrument');
    await expect(
      applyTerminalAction(runtime, {
        operation: 'drawing',
        arguments: {
          chart_id: chart.chart_id,
          action: 'teleport',
          document: doc,
        },
      })
    ).rejects.toThrow(
      'Drawing action must be create, update, delete, select, undo or redo.'
    );
  });
});

describe('applyTerminalAction templates', () => {
  it('saves, applies and deletes a template', async () => {
    const runtime = await demoRuntime();
    const chart = activeChart(runtime.workspace.get());
    await applyTerminalAction(runtime, {
      operation: 'template',
      arguments: {
        chart_id: chart.chart_id,
        action: 'save',
        template_id: 'tpl-1',
        name: 'My template',
      },
    });
    expect(
      runtime.templates.list().some(row => row.template_id === 'tpl-1')
    ).toBe(true);
    await applyTerminalAction(runtime, {
      operation: 'template',
      arguments: {
        chart_id: chart.chart_id,
        action: 'apply',
        template_id: 'tpl-1',
      },
    });
    await applyTerminalAction(runtime, {
      operation: 'template',
      arguments: {
        chart_id: chart.chart_id,
        action: 'delete',
        template_id: 'tpl-1',
      },
    });
    expect(
      runtime.templates.list().some(row => row.template_id === 'tpl-1')
    ).toBe(false);
  });

  it('rejects incomplete and unknown template actions', async () => {
    const runtime = await demoRuntime();
    const chart = activeChart(runtime.workspace.get());
    await expect(
      applyTerminalAction(runtime, {
        operation: 'template',
        arguments: {chart_id: chart.chart_id, action: 'save'},
      })
    ).rejects.toThrow('Provide template_id and name.');
    await expect(
      applyTerminalAction(runtime, {
        operation: 'template',
        arguments: {
          chart_id: chart.chart_id,
          action: 'apply',
          template_id: 'x',
        },
      })
    ).rejects.toThrow('Template not found.');
    await expect(
      applyTerminalAction(runtime, {
        operation: 'template',
        arguments: {chart_id: chart.chart_id, action: 'publish'},
      })
    ).rejects.toThrow('Template action must be save, apply or delete.');
  });
});

describe('applyTerminalAction workspace', () => {
  it('rejects a document that is not a workspace', async () => {
    const runtime = await demoRuntime();
    await expect(
      applyTerminalAction(runtime, {
        operation: 'workspace',
        arguments: {document: {}},
      })
    ).rejects.toThrow(
      'document must satisfy the complete WorkspaceDocument schema.'
    );
  });

  it('rejects duplicate chart ids', async () => {
    const runtime = await demoRuntime();
    const doc = runtime.workspace.get();
    const first = doc.charts[0];
    if (!first) throw new Error('no charts in the demo workspace');
    await expect(
      applyTerminalAction(runtime, {
        operation: 'workspace',
        arguments: {
          document: {...doc, charts: [first, {...first}]},
        },
      })
    ).rejects.toThrow('unique chart ids and a valid active chart');
  });

  it('replaces the workspace with a valid document', async () => {
    const runtime = await demoRuntime();
    const result = await applyTerminalAction(runtime, {
      operation: 'workspace',
      arguments: {document: runtime.workspace.get()},
    });
    expect(result).toMatchObject({ok: true});
  });

  it('imports a workspace file and rejects a corrupt one', async () => {
    const runtime = await demoRuntime();
    const text = exportWorkspaceFile(runtime.workspace.get(), [], Date.now());
    const result = await applyTerminalAction(runtime, {
      operation: 'workspace',
      arguments: {file: text},
    });
    expect(result).toMatchObject({ok: true});
    await expect(
      applyTerminalAction(runtime, {
        operation: 'workspace',
        arguments: {file: 'not json'},
      })
    ).rejects.toThrow();
  });
});

describe('applyTerminalAction export and screenshot', () => {
  it('exports the workspace file with its drawings', async () => {
    const runtime = await demoRuntime();
    const result = await applyTerminalAction(runtime, {
      operation: 'export',
      arguments: {},
    });
    expect(result).toMatchObject({
      mime_type: 'application/json',
      name: 'joseph-workspace.json',
    });
    expect(typeof (result as {text: string}).text).toBe('string');
  });

  it('rejects a screenshot without a mounted chart', async () => {
    const runtime = await demoRuntime();
    await expect(
      applyTerminalAction(runtime, {
        operation: 'screenshot',
        arguments: {},
      })
    ).rejects.toThrow('Mounted chart is not ready for a screenshot.');
  });

  it('returns the mounted chart screenshot with its caption', async () => {
    const runtime = await demoRuntime();
    const chart = activeChart(runtime.workspace.get());
    const port = {
      screenshot: () => 'data:image/png;base64,AA',
    } as unknown as ChartPort;
    runtime.charts.set(chart.chart_id, port);
    const result = await applyTerminalAction(runtime, {
      operation: 'screenshot',
      arguments: {},
    });
    expect(result).toMatchObject({
      mime_type: 'image/png',
      data_url: 'data:image/png;base64,AA',
    });
  });

  it('rejects an unsupported operation', async () => {
    const runtime = await demoRuntime();
    await expect(
      applyTerminalAction(runtime, {
        operation: 'javascript',
        arguments: {},
      })
    ).rejects.toThrow('Unsupported browser operation.');
  });
});

/** One visible-range change recorded by the probe port. */
interface ViewportRange {
  /** Start of the requested range (UTC ms). */
  fromMs: number;
  /** End of the requested range (UTC ms). */
  toMs: number;
}

/** A recording chart port probe for viewport tests. */
interface ViewportProbe {
  /** The port to mount. */
  port: ChartPort;
  /** Ranges passed to `setVisibleRange`, oldest first. */
  ranges: ViewportRange[];
}

/**
 * Builds a chart port probe with a fixed view and data range.
 * @param range Initial visible range, or null without one.
 * @param bounds Loaded bar span, or null without data.
 * @param bars Visible bar count reported by `serialize`.
 * @return Probe recording every `setVisibleRange`.
 */
function viewportProbe(
  range: ViewportRange | null,
  bounds: ViewportRange | null,
  bars: number | null = null
): ViewportProbe {
  const ranges: ViewportRange[] = [];
  let current = range;
  const port = {
    serialize: () => ({
      visibleRange: current,
      visibleBars: current === null ? null : bars,
    }),
    dataRange: () => bounds,
    setVisibleRange: (next: ViewportRange) => {
      ranges.push(next);
      current = next;
    },
  } as unknown as ChartPort;
  return {port, ranges};
}

describe('terminalSnapshot viewport, tabs and study values', () => {
  it('publishes viewports from the live port and the saved range', async () => {
    const runtime = await demoRuntime();
    const chart = activeChart(runtime.workspace.get());
    const probe = viewportProbe({fromMs: 1_000_000, toMs: 2_000_000}, null, 42);
    runtime.charts.set(chart.chart_id, probe.port);
    const snapshot = terminalSnapshot(runtime);
    const viewports = snapshot.viewports as Array<{
      chart_id: string;
      active: boolean;
      visible_range: ViewportRange | null;
      visible_bars: number | null;
    }>;
    expect(viewports).toEqual([
      {
        chart_id: chart.chart_id,
        active: true,
        visible_range: {from_ms: 1_000_000, to_ms: 2_000_000},
        visible_bars: 42,
      },
    ]);
    expect(snapshot.operations).toContain('viewport');
    expect(snapshot.operations).toContain('replay_trade');
  });

  it('falls back to the saved range of an unmounted chart', async () => {
    const runtime = await demoRuntime();
    const chart = activeChart(runtime.workspace.get());
    await applyTerminalAction(runtime, {
      operation: 'viewport',
      arguments: {
        chart_id: chart.chart_id,
        action: 'set_range',
        from_ms: 500_000,
        to_ms: 900_000,
      },
    });
    const viewports = terminalSnapshot(runtime).viewports as Array<{
      visible_range: ViewportRange | null;
      visible_bars: number | null;
    }>;
    expect(viewports[0]?.visible_range).toEqual({
      from_ms: 500_000,
      to_ms: 900_000,
    });
    expect(viewports[0]?.visible_bars).toBeNull();
  });

  it('enumerates the open workspace tabs', async () => {
    const runtime = await demoRuntime();
    runtime.dispatchWorkspaces({type: 'new', workspaceId: 'ws-test'});
    const tabs = terminalSnapshot(runtime).open_workspaces as Array<{
      workspace_id: string;
      name: string;
      active: boolean;
      charts: Array<{
        chart_id: string;
        instrument_id: string;
        timeframe: string;
      }>;
    }>;
    expect(tabs.map(tab => tab.workspace_id)).toEqual(['default', 'ws-test']);
    expect(tabs.find(tab => tab.workspace_id === 'ws-test')?.active).toBe(true);
    expect(tabs.find(tab => tab.workspace_id === 'default')?.active).toBe(
      false
    );
    const charts = tabs[0]?.charts ?? [];
    expect(charts.length).toBeGreaterThan(0);
    expect(charts[0]).toHaveProperty('instrument_id');
    expect(charts[0]).toHaveProperty('timeframe');
  });

  it('publishes the latest-bar values of the visible studies', async () => {
    const runtime = await demoRuntime();
    const chart = activeChart(runtime.workspace.get());
    const study = (patch: Partial<StudyState>): StudyState => ({
      study_id: 'st-1',
      script_id: 'builtin:fast',
      version: 0,
      kind: 'indicator',
      name: 'Fast',
      visible: true,
      inputs: {},
      colors: {},
      style: defaultStudyStyle(),
      ...patch,
    });
    runtime.dispatch({
      type: 'addStudy',
      chartId: chart.chart_id,
      study: study({}),
    });
    runtime.dispatch({
      type: 'addStudy',
      chartId: chart.chart_id,
      study: study({study_id: 'st-hidden', visible: false}),
    });
    const result = {
      plots: [
        {
          name: 'Fast',
          points: [
            {time_ms: 1_000, value: 12.5},
            {time_ms: 2_000, value: 13.5},
          ],
        },
        {
          name: 'Shifted',
          points: [
            {time_ms: 1_000, value: 7},
            {time_ms: 2_000, value: 8},
          ],
        },
      ],
      plot_styles: {Shifted: {offset: 1}},
    } as unknown as ScriptResult;
    pythonState(runtime).results.set({
      [`${chart.chart_id}:st-1`]: result,
      [`${chart.chart_id}:st-hidden`]: result,
    });
    const values = terminalSnapshot(runtime).study_values as Array<{
      chart_id: string;
      study_id: string;
      values: Record<string, number | null>;
    }>;
    // The offset plot shows the previous bar's value; hidden studies are
    // out, and builtin studies without a run report empty values.
    expect(values.find(row => row.study_id === 'st-1')).toEqual({
      chart_id: chart.chart_id,
      study_id: 'st-1',
      values: {Fast: 13.5, Shifted: 7},
    });
    expect(values.some(row => row.study_id === 'st-hidden')).toBe(false);
    expect(values.every(row => row.chart_id === chart.chart_id)).toBe(true);
  });
});

describe('applyTerminalAction viewport', () => {
  it('zooms the chart and the document to a validated range', async () => {
    const runtime = await demoRuntime();
    const chart = activeChart(runtime.workspace.get());
    const probe = viewportProbe(null, null);
    runtime.charts.set(chart.chart_id, probe.port);
    await applyTerminalAction(runtime, {
      operation: 'viewport',
      arguments: {
        chart_id: chart.chart_id,
        action: 'set_range',
        from_ms: 1_000_000,
        to_ms: 2_000_000,
      },
    });
    expect(probe.ranges).toEqual([{fromMs: 1_000_000, toMs: 2_000_000}]);
    const saved = activeChart(runtime.workspace.get()).visible_range;
    expect(saved).toEqual({from_ms: 1_000_000, to_ms: 2_000_000});
  });

  it('rejects malformed ranges, spans and actions', async () => {
    const runtime = await demoRuntime();
    const chart = activeChart(runtime.workspace.get());
    const base = {chart_id: chart.chart_id};
    await expect(
      applyTerminalAction(runtime, {
        operation: 'viewport',
        arguments: {...base, action: 'teleport'},
      })
    ).rejects.toThrow('Viewport action must be set_range or scroll_to_date.');
    for (const args of [
      {action: 'set_range', from_ms: 2_000_000, to_ms: 1_000_000},
      {action: 'set_range', from_ms: 1_000_000.5, to_ms: 2_000_000},
      {action: 'set_range', from_ms: -1, to_ms: 2_000_000},
      {action: 'set_range', from_ms: 0, to_ms: 30_000},
      {action: 'set_range', from_ms: 0, to_ms: 4_000_000_000_000_000},
      {action: 'set_range'},
      {action: 'scroll_to_date', time_ms: 'yesterday'},
      {action: 'scroll_to_date', time_ms: -5},
    ]) {
      await expect(
        applyTerminalAction(runtime, {
          operation: 'viewport',
          arguments: {...base, ...args},
        })
      ).rejects.toThrow();
    }
  });

  it('recenters the span on a date, clamped into the loaded bars', async () => {
    const runtime = await demoRuntime();
    const chart = activeChart(runtime.workspace.get());
    const probe = viewportProbe(
      {fromMs: 1_000_000, toMs: 1_600_000},
      {fromMs: 0, toMs: 10_000_000}
    );
    runtime.charts.set(chart.chart_id, probe.port);
    const scroll = async (timeMs: number): Promise<void> => {
      await applyTerminalAction(runtime, {
        operation: 'viewport',
        arguments: {
          chart_id: chart.chart_id,
          action: 'scroll_to_date',
          time_ms: timeMs,
        },
      });
    };
    await scroll(5_000_000);
    expect(probe.ranges.at(-1)).toEqual({fromMs: 4_700_000, toMs: 5_300_000});
    await scroll(100_000);
    expect(probe.ranges.at(-1)).toEqual({fromMs: 0, toMs: 600_000});
    await scroll(9_900_000);
    expect(probe.ranges.at(-1)).toEqual({fromMs: 9_400_000, toMs: 10_000_000});
  });

  it('keeps the span when it is wider than the loaded data', async () => {
    const runtime = await demoRuntime();
    const chart = activeChart(runtime.workspace.get());
    const probe = viewportProbe(
      {fromMs: 0, toMs: 1_000_000},
      {fromMs: 100_000, toMs: 400_000}
    );
    runtime.charts.set(chart.chart_id, probe.port);
    await applyTerminalAction(runtime, {
      operation: 'viewport',
      arguments: {
        chart_id: chart.chart_id,
        action: 'scroll_to_date',
        time_ms: 250_000,
      },
    });
    expect(probe.ranges.at(-1)).toEqual({fromMs: 100_000, toMs: 1_100_000});
  });

  it('recenters from the saved range when no chart is mounted', async () => {
    const runtime = await demoRuntime();
    const chart = activeChart(runtime.workspace.get());
    await applyTerminalAction(runtime, {
      operation: 'viewport',
      arguments: {
        chart_id: chart.chart_id,
        action: 'set_range',
        from_ms: 1_000_000,
        to_ms: 2_000_000,
      },
    });
    await applyTerminalAction(runtime, {
      operation: 'viewport',
      arguments: {
        chart_id: chart.chart_id,
        action: 'scroll_to_date',
        time_ms: 3_000_000,
      },
    });
    const saved = activeChart(runtime.workspace.get()).visible_range;
    expect(saved).toEqual({from_ms: 2_500_000, to_ms: 3_500_000});
  });

  it('refuses to scroll a chart that has no visible range yet', async () => {
    const runtime = await demoRuntime();
    const chart = activeChart(runtime.workspace.get());
    await expect(
      applyTerminalAction(runtime, {
        operation: 'viewport',
        arguments: {
          chart_id: chart.chart_id,
          action: 'scroll_to_date',
          time_ms: 1_000_000,
        },
      })
    ).rejects.toThrow('no visible range yet');
  });
});

describe('applyTerminalAction replay_trade', () => {
  /**
   * Starts replay on the active chart at one hour before now.
   * @param runtime Runtime.
   * @return Chart id being replayed.
   */
  async function replayingChart(runtime: TerminalRuntime): Promise<string> {
    const chart = activeChart(runtime.workspace.get());
    await applyTerminalAction(runtime, {
      operation: 'replay',
      arguments: {
        chart_id: chart.chart_id,
        state: {phase: 'paused', cursorMs: Date.now() - 3_600_000, speed: 1},
      },
    });
    return chart.chart_id;
  }

  it('requires an active replay cursor', async () => {
    const runtime = await demoRuntime();
    const chart = activeChart(runtime.workspace.get());
    await expect(
      applyTerminalAction(runtime, {
        operation: 'replay_trade',
        arguments: {chart_id: chart.chart_id, side: 'buy', quantity_base: '1'},
      })
    ).rejects.toThrow('requires an active replay cursor');
  });

  it('validates the side, the quantity and the account', async () => {
    const runtime = await demoRuntime();
    const chartId = await replayingChart(runtime);
    await expect(
      applyTerminalAction(runtime, {
        operation: 'replay_trade',
        arguments: {chart_id: chartId, side: 'hold', quantity_base: '1'},
      })
    ).rejects.toThrow('side must be buy or sell.');
    for (const quantity of ['abc', '0', '-1', '', 5]) {
      await expect(
        applyTerminalAction(runtime, {
          operation: 'replay_trade',
          arguments: {chart_id: chartId, side: 'buy', quantity_base: quantity},
        })
      ).rejects.toThrow('quantity_base must be a positive decimal string.');
    }
    await expect(
      applyTerminalAction(runtime, {
        operation: 'replay_trade',
        arguments: {
          chart_id: chartId,
          side: 'buy',
          quantity_base: '1',
          limit_price: 'not-a-price',
        },
      })
    ).rejects.toThrow('limit_price must be a positive decimal string.');
    await expect(
      applyTerminalAction(runtime, {
        operation: 'replay_trade',
        arguments: {chart_id: chartId, side: 'buy', quantity_base: '1'},
      })
    ).rejects.toThrow('Select a trading account');
  });

  it('submits a paper order at an explicit price in DEMO', async () => {
    const runtime = await demoRuntime();
    const chartId = await replayingChart(runtime);
    // The DEMO paper account the trading ticket uses.
    runtime.account.set('acct-paper-demo');
    const result = await applyTerminalAction(runtime, {
      operation: 'replay_trade',
      arguments: {
        chart_id: chartId,
        side: 'buy',
        quantity_base: '0.001',
        limit_price: '95000',
      },
    });
    const trade = (result as {trade: Record<string, unknown>}).trade;
    expect(trade.mode).toBe('PAPER');
    expect(trade.side).toBe('buy');
    expect(trade.quantity_base).toBe('0.001');
    expect(Number(trade.limit_price)).toBeGreaterThan(0);
    expect(typeof trade.intent_id).toBe('string');
    expect(trade.risk_decision).toBe('ALLOW');
    expect(Array.isArray(trade.orders)).toBe(true);
    expect(typeof trade.cursor_ms).toBe('number');
    expect((result as {ok: boolean}).ok).toBe(true);
  });

  it('prices the order at the cursor bar close in DEMO', async () => {
    const runtime = await demoRuntime();
    const chartId = await replayingChart(runtime);
    runtime.account.set('acct-paper-demo');
    const result = await applyTerminalAction(runtime, {
      operation: 'replay_trade',
      arguments: {chart_id: chartId, side: 'sell', quantity_base: '0.002'},
    });
    const trade = (result as {trade: Record<string, unknown>}).trade;
    expect(trade.mode).toBe('PAPER');
    expect(trade.side).toBe('sell');
    const price = Number(trade.limit_price);
    expect(Number.isFinite(price)).toBe(true);
    expect(price).toBeGreaterThan(0);
  });

  it('exits replay before trading', async () => {
    const runtime = await demoRuntime();
    const chartId = await replayingChart(runtime);
    runtime.account.set('acct-paper-demo');
    await applyTerminalAction(runtime, {
      operation: 'replay',
      arguments: {chart_id: chartId, state: null},
    });
    await expect(
      applyTerminalAction(runtime, {
        operation: 'replay_trade',
        arguments: {chart_id: chartId, side: 'buy', quantity_base: '1'},
      })
    ).rejects.toThrow('requires an active replay cursor');
  });
});

describe('McpControl', () => {
  it('explains the demo connection in DEMO mode', async () => {
    const runtime = await demoRuntime();
    render(<McpControl runtime={runtime} />);
    expect(screen.getByLabelText('MCP settings')).toBeInTheDocument();
    expect(
      screen.getByText('Connect the market engine to configure MCP.')
    ).toBeInTheDocument();
  });
});
