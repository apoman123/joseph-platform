/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Tests for the chart-style settings fields in the top bar:
 * each field shows only while the active chart is its style, commits valid
 * values to the chart settings, returns a cleared field to the automatic
 * value or the factory default, and restores after a reload.
 */

import {activeChart} from '@joseph/terminal-shell';
import {act, fireEvent, render, screen, waitFor} from '@testing-library/react';
import {beforeEach, describe, expect, it} from 'vitest';
import {composeFeatures} from '../composition/features';
import {createRuntime, type TerminalRuntime} from '../composition/runtime';
import {RuntimeProvider} from './runtime-context';
import {TopBar} from './top-bar';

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
 * Renders the top bar over a runtime.
 * @param runtime Runtime.
 * @return Render result.
 */
function renderTopBar(runtime: TerminalRuntime) {
  return render(
    <RuntimeProvider runtime={runtime}>
      <TopBar />
    </RuntimeProvider>
  );
}

/**
 * Switches the chart style and waits for the store.
 * @param runtime Runtime.
 * @param chartId Chart id.
 * @param chartType Style to select.
 */
async function selectStyle(
  runtime: TerminalRuntime,
  chartId: string,
  chartType: 'baseline' | 'candles' | 'kagi' | 'line_break' | 'point_figure'
): Promise<void> {
  const select = screen.getByLabelText('Chart style');
  fireEvent.change(select, {target: {value: chartType}});
  await waitFor(
    () =>
      void expect(activeChart(runtime.workspace.get()).chart_type).toBe(
        chartType
      )
  );
}

beforeEach(() => void localStorage.clear());

describe('chart-style settings fields', () => {
  it('shows the baseline level only for the baseline style', async () => {
    const runtime = createRuntime(composeFeatures, DEMO);
    await runtime.registry.activateAll();
    renderTopBar(runtime);
    const chartId = activeChart(runtime.workspace.get()).chart_id;
    expect(screen.queryByTestId('baseline-level')).toBeNull();

    await selectStyle(runtime, chartId, 'baseline');
    const field = screen.getByTestId('baseline-level');
    expect(field).toHaveAttribute('placeholder', '50');
    fireEvent.change(field, {target: {value: '30'}});
    await waitFor(
      () =>
        void expect(
          activeChart(runtime.workspace.get()).settings?.baseline?.level_percent
        ).toBe(30)
    );
    // An out-of-range level never commits.
    fireEvent.change(field, {target: {value: '150'}});
    await waitFor(
      () =>
        void expect(
          activeChart(runtime.workspace.get()).settings?.baseline?.level_percent
        ).toBe(30)
    );
    // An empty field returns the level to its default.
    fireEvent.change(field, {target: {value: ''}});
    await waitFor(
      () =>
        void expect(
          activeChart(runtime.workspace.get()).settings?.baseline
        ).toBeUndefined()
    );
    // The field hides with the style.
    await selectStyle(runtime, chartId, 'candles');
    expect(screen.queryByTestId('baseline-level')).toBeNull();
    runtime.flush();
  });

  it('commits the Kagi reversal and clears it back to automatic', async () => {
    const runtime = createRuntime(composeFeatures, DEMO);
    await runtime.registry.activateAll();
    renderTopBar(runtime);
    const chartId = activeChart(runtime.workspace.get()).chart_id;
    expect(screen.queryByTestId('kagi-reversal')).toBeNull();

    await selectStyle(runtime, chartId, 'kagi');
    const field = screen.getByTestId('kagi-reversal');
    expect(field).toHaveAttribute('placeholder', 'auto');
    fireEvent.change(field, {target: {value: '2.5'}});
    await waitFor(
      () =>
        void expect(
          activeChart(runtime.workspace.get()).settings?.kagi?.reversal
        ).toBe(2.5)
    );
    fireEvent.change(field, {target: {value: ''}});
    await waitFor(
      () =>
        void expect(
          activeChart(runtime.workspace.get()).settings?.kagi?.reversal
        ).toBeNull()
    );
    runtime.flush();
  });

  it('commits the Line Break count and rejects values below one', async () => {
    const runtime = createRuntime(composeFeatures, DEMO);
    await runtime.registry.activateAll();
    renderTopBar(runtime);
    const chartId = activeChart(runtime.workspace.get()).chart_id;

    await selectStyle(runtime, chartId, 'line_break');
    const field = screen.getByTestId('line-break-lines');
    expect(field).toHaveAttribute('placeholder', '3');
    fireEvent.change(field, {target: {value: '5'}});
    await waitFor(
      () =>
        void expect(
          activeChart(runtime.workspace.get()).settings?.line_break?.lines
        ).toBe(5)
    );
    // A count below one never commits; the stored value stays.
    fireEvent.change(field, {target: {value: '0'}});
    await waitFor(
      () =>
        void expect(
          activeChart(runtime.workspace.get()).settings?.line_break?.lines
        ).toBe(5)
    );
    // An empty field returns the count to its default.
    fireEvent.change(field, {target: {value: ''}});
    await waitFor(
      () =>
        void expect(
          activeChart(runtime.workspace.get()).settings?.line_break
        ).toBeUndefined()
    );
    runtime.flush();
  });

  it('commits the Point & Figure box size and reversal', async () => {
    const runtime = createRuntime(composeFeatures, DEMO);
    await runtime.registry.activateAll();
    renderTopBar(runtime);
    const chartId = activeChart(runtime.workspace.get()).chart_id;
    expect(screen.queryByTestId('point-figure-box-size')).toBeNull();

    await selectStyle(runtime, chartId, 'point_figure');
    const box = screen.getByTestId('point-figure-box-size');
    const reversal = screen.getByTestId('point-figure-reversal');
    expect(box).toHaveAttribute('placeholder', 'auto');
    expect(reversal).toHaveAttribute('placeholder', '3');
    fireEvent.change(box, {target: {value: '1.5'}});
    await waitFor(
      () =>
        void expect(
          activeChart(runtime.workspace.get()).settings?.point_figure?.box_size
        ).toBe(1.5)
    );
    fireEvent.change(reversal, {target: {value: '5'}});
    await waitFor(
      () =>
        void expect(
          activeChart(runtime.workspace.get()).settings?.point_figure?.reversal
        ).toBe(5)
    );
    // Clearing the box size returns to automatic; the reversal survives.
    fireEvent.change(box, {target: {value: ''}});
    await waitFor(
      () =>
        void expect(
          activeChart(runtime.workspace.get()).settings?.point_figure?.box_size
        ).toBeNull()
    );
    expect(
      activeChart(runtime.workspace.get()).settings?.point_figure?.reversal
    ).toBe(5);
    runtime.flush();
  });

  it('restores the style settings after a reload', () => {
    const runtime = createRuntime(() => [], DEMO);
    const chartId = activeChart(runtime.workspace.get()).chart_id;
    act(() => {
      runtime.dispatch({type: 'setChartType', chartId, chartType: 'kagi'});
      runtime.dispatch({
        type: 'patchChartSettings',
        chartId,
        patch: {kagi: {reversal: 2.5}, baseline: {level_percent: 40}},
      });
    });
    runtime.flush();

    const reloaded = createRuntime(() => [], DEMO);
    const restored = activeChart(reloaded.workspace.get());
    expect(restored.chart_type).toBe('kagi');
    expect(restored.settings?.kagi?.reversal).toBe(2.5);
    expect(restored.settings?.baseline?.level_percent).toBe(40);
    reloaded.flush();
  });
});
