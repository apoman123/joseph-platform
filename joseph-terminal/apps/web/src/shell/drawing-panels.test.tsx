/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Tests of the drawing panels: the group bar of several
 * selected drawings, the structured settings dialog (levels, visibility),
 * the default star and templates, and the chart menu's "Remove
 * drawings".
 */

import type {DrawingDocument} from '@joseph/contracts';
import {createStore} from '@joseph/feature-registry';
import {createCommand, createDrawing, DrawingStore} from '@joseph/drawing-core';
import {fireEvent, render, screen, within} from '@testing-library/react';
import {describe, expect, it} from 'vitest';
import {composeFeatures} from '../composition/features';
import {createRuntime, type TerminalRuntime} from '../composition/runtime';
import {RemoveDrawingsMenuItem} from '../features/drawing/drawing-menus';
import {DrawingStyleBar} from './drawing-style-bar';
import {RuntimeProvider} from './runtime-context';

/** DEMO configuration. */
const DEMO = {
  marketApiUrl: null,
  marketWsUrl: null,
  executionApiUrl: null,
  executionWsUrl: null,
  devToken: null,
  demo: true,
};

/**
 * Creates and activates a DEMO runtime on fresh storage.
 * @return Runtime.
 */
async function demoRuntime(): Promise<TerminalRuntime> {
  window.localStorage.clear();
  const runtime = createRuntime(composeFeatures, DEMO);
  await runtime.registry.activateAll();
  return runtime;
}

/**
 * Seeds drawings into chart-1's store.
 * @param runtime Runtime.
 * @param docs Tool id and drawing id of each drawing.
 * @return Store.
 */
function seed(
  runtime: TerminalRuntime,
  docs: Array<[string, string, Record<string, unknown>?]>
): DrawingStore {
  const store = new DrawingStore();
  docs.forEach(([toolId, id, props], i) => {
    const doc: DrawingDocument = createDrawing({
      toolId,
      toolVersion: 1,
      instrumentId: 'mock:perp:BTCUSD',
      timeframe: null,
      anchors: [
        {time_ms: 0, price: '100'},
        {time_ms: 60_000, price: '110'},
      ],
      style: {color: '#e66fd2', line_width: 1, line_style: 'solid'},
      props,
      zIndex: i + 1,
      nowMs: 1,
      newId: () => id,
    });
    store.execute(createCommand(doc));
  });
  runtime.drawing.stores.set('chart-1', store);
  return store;
}

/**
 * Renders the style bar of chart-1.
 * @param runtime Runtime.
 */
function renderBar(runtime: TerminalRuntime): void {
  render(
    <RuntimeProvider runtime={runtime}>
      <DrawingStyleBar chartId="chart-1" />
    </RuntimeProvider>
  );
}

describe('drawing group bar', () => {
  it('recolours, locks and deletes several drawings as one undo entry each', async () => {
    const runtime = await demoRuntime();
    const store = seed(runtime, [
      ['trendline', 'a'],
      ['rectangle', 'b'],
      ['ray', 'c'],
    ]);
    runtime.drawing.selection.set({
      chartId: 'chart-1',
      drawingId: 'b',
      ids: ['a', 'b'],
    });
    renderBar(runtime);
    expect(screen.getByTestId('drawing-group-count').textContent).toBe(
      '2 drawings'
    );
    const bar = screen.getByTestId('drawing-group-bar');
    fireEvent.click(within(bar).getByRole('button', {name: 'Color #3cc79a'}));
    expect(store.find('a')?.style.color).toBe('#3cc79a');
    expect(store.find('b')?.style.color).toBe('#3cc79a');
    expect(store.find('c')?.style.color).toBe('#e66fd2');
    store.undo();
    expect(store.find('a')?.style.color).toBe('#e66fd2');
    expect(store.find('b')?.style.color).toBe('#e66fd2');
    fireEvent.click(screen.getByTestId('group-lock'));
    expect(store.find('a')?.locked && store.find('b')?.locked).toBe(true);
    fireEvent.click(screen.getByTestId('group-lock'));
    fireEvent.click(screen.getByTestId('group-delete'));
    expect(store.get().drawings.map(d => d.drawing_id)).toEqual(['c']);
    store.undo();
    expect(store.get().drawings).toHaveLength(3);
  });
});

describe('drawing settings dialog', () => {
  it('edits reference Fibonacci levels and applies them as one change', async () => {
    const runtime = await demoRuntime();
    const store = seed(runtime, [['reference.fib-retracement', 'f']]);
    runtime.drawing.selection.set({chartId: 'chart-1', drawingId: 'f'});
    renderBar(runtime);
    fireEvent.click(screen.getByTestId('drawing-settings'));
    const rows = screen.getAllByTestId('drawing-level');
    expect(rows.length).toBeGreaterThan(3);
    const first = rows[0];
    if (!first) throw new Error('no level rows');
    fireEvent.click(within(first).getByRole('checkbox'));
    fireEvent.click(screen.getByTestId('drawing-level-add'));
    fireEvent.click(screen.getByTestId('drawing-settings-apply'));
    const levels = (
      store.find('f')?.props as {
        reference_style: {levels: Array<{coeff: number; visible: boolean}>};
      }
    ).reference_style.levels;
    expect(levels[0]?.visible).toBe(false);
    expect(levels).toHaveLength(rows.length + 1);
    store.undo();
    expect(
      (store.find('f')?.props as {reference_style?: unknown}).reference_style
    ).toBeUndefined();
  });

  it('restricts a drawing to the chart interval with a quick pick', async () => {
    const runtime = await demoRuntime();
    const store = seed(runtime, [['trendline', 't']]);
    runtime.drawing.selection.set({chartId: 'chart-1', drawingId: 't'});
    renderBar(runtime);
    const timeframe = runtime.workspace
      .get()
      .charts.find(chart => chart.chart_id === 'chart-1')?.timeframe;
    expect(screen.getByTestId('drawing-visibility').ariaPressed).toBe('false');
    fireEvent.click(screen.getByTestId('drawing-visibility'));
    fireEvent.click(screen.getByTestId('visibility-only'));
    fireEvent.click(screen.getByTestId('drawing-settings-apply'));
    const intervals = store.find('t')?.intervals;
    expect(intervals).not.toBeNull();
    const enabled = Object.entries(intervals ?? {}).filter(
      ([, range]) => range.enabled
    );
    expect(enabled).toHaveLength(1);
    expect(timeframe).toBeDefined();
    expect(screen.getByTestId('drawing-visibility').ariaPressed).toBe('true');
  });
});

describe('drawing defaults and templates', () => {
  it('stars a look for new drawings and saves and applies a template', async () => {
    const runtime = await demoRuntime();
    const store = seed(runtime, [
      ['trendline', 'a'],
      ['trendline', 'b'],
    ]);
    store.update(
      'a',
      doc => ({...doc, style: {...doc.style, line_width: 4}}),
      'Wider'
    );
    runtime.drawing.selection.set({chartId: 'chart-1', drawingId: 'a'});
    renderBar(runtime);
    fireEvent.click(screen.getByTestId('drawing-default-star'));
    expect(
      runtime.drawing.templates.defaultFor('trendline')?.style
    ).toMatchObject({line_width: 4});
    fireEvent.click(screen.getByTestId('drawing-templates'));
    fireEvent.change(screen.getByTestId('drawing-template-name'), {
      target: {value: 'Wide'},
    });
    fireEvent.click(screen.getByTestId('drawing-template-save'));
    expect(runtime.drawing.templates.templates('trendline')[0]?.name).toBe(
      'Wide'
    );
    // Apply it to the other line.
    runtime.drawing.selection.set({chartId: 'chart-1', drawingId: 'b'});
    fireEvent.click(await screen.findByTestId('drawing-templates'));
    fireEvent.click(screen.getByTestId('drawing-template-Wide'));
    expect(store.find('b')?.style.line_width).toBe(4);
    fireEvent.click(screen.getByTestId('drawing-templates'));
    fireEvent.click(screen.getByTestId('drawing-template-reset'));
    expect(store.find('b')?.style.line_width).not.toBe(4);
  });
});

describe('chart context menu', () => {
  it('removes every unlocked drawing of the chart as one undo entry', async () => {
    const runtime = await demoRuntime();
    const store = seed(runtime, [
      ['trendline', 'a'],
      ['ray', 'b'],
    ]);
    store.update('b', doc => ({...doc, locked: true}), 'Lock');
    const menuChart = createStore<string | null>('chart-1');
    render(
      <RuntimeProvider runtime={runtime}>
        <RemoveDrawingsMenuItem runtime={runtime} menuChart={menuChart} />
      </RuntimeProvider>
    );
    const item = screen.getByTestId('context-remove-drawings');
    expect(item.textContent).toBe('Remove drawings (2)');
    fireEvent.click(item);
    expect(store.get().drawings.map(d => d.drawing_id)).toEqual(['b']);
    store.undo();
    expect(store.get().drawings).toHaveLength(2);
  });
});
