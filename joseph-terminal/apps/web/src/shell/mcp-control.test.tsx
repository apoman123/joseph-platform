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
import {
  createDrawing,
  createCommand,
  DrawingStore,
  setDrawingFlags,
} from '@joseph/drawing-core';
import {
  activeChart,
  exportWorkspaceFile,
  type ReplayState,
} from '@joseph/terminal-shell';
import {describe, expect, it} from 'vitest';
import {composeFeatures} from '../composition/features';
import {createRuntime, type TerminalRuntime} from '../composition/runtime';
import {applyTerminalAction, McpControl, terminalSnapshot} from './mcp-control';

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
