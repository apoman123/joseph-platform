/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Component tests for the parameter sweep: the grid becomes
 * one batch request over the selected strategy's inputs, the heatmap shows
 * the chosen metric per parameter pair, and the metric switch re-reads the
 * stored cells without a second batch.
 */

import type {
  ScriptBatchEntry,
  ScriptBatchResult,
  ScriptBatchRun,
  ScriptResult,
} from '@joseph/contracts';
import {screen, waitFor, within} from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import {afterEach, describe, expect, it, vi} from 'vitest';
import {
  renderFeature,
  type RenderedFeature,
} from '../trading/testing/fake-context';
import {STRATEGY_FEATURE} from './index';

let rendered: RenderedFeature | null = null;

afterEach(() => {
  rendered?.dispose();
  rendered = null;
});

/**
 * Renders the panel and waits for the built-in strategies.
 * @return Rendered feature.
 */
async function renderPanel(): Promise<RenderedFeature> {
  rendered = await renderFeature(STRATEGY_FEATURE, 'side-panel');
  await screen.findByRole('option', {name: 'EMA Trend Long'});
  return rendered;
}

/**
 * Builds one batch entry whose run carries the given metrics.
 * @param scriptId Strategy id.
 * @param metrics The run's metric map.
 * @return The entry.
 */
function entry(
  scriptId: string,
  metrics: Record<string, number>
): ScriptBatchEntry {
  return {
    script_id: scriptId,
    result: {
      script_id: scriptId,
      version: 0,
      kind: 'strategy',
      source_hash: 'test',
      instrument_id: 'mock:perp:BTCUSD',
      tf: '1h',
      bars_count: 100,
      feed_state: 'TEST',
      data_source: 'mock',
      complete: true,
      overlay: false,
      plots: [],
      fills: [],
      equity_curve: [],
      metrics,
    } as unknown as ScriptResult,
    error: null,
  };
}

/** The swept strategy's id. */
const SCRIPT = 'builtin:ema-trend-long';

/**
 * Builds a batch result of `count` studies with distinct metrics.
 * @param count Studies to return.
 * @return The batch result.
 */
function batchResult(count: number): ScriptBatchResult {
  const values = [
    {net_profit: 100, sharpe: 1.5, max_drawdown_pct: 2},
    {net_profit: 200, sharpe: 2.25, max_drawdown_pct: 4},
    {net_profit: 300, sharpe: 3, max_drawdown_pct: 6},
    {net_profit: 400, sharpe: 3.75, max_drawdown_pct: 8},
  ];
  return {results: values.slice(0, count).map(m => entry(SCRIPT, m))};
}

describe('parameter sweep', () => {
  it('runs the input grid as one batch and tiles the heatmap', async () => {
    const {ctx} = await renderPanel();
    const batch = vi
      .spyOn(ctx.clients.studies, 'runBatch')
      .mockResolvedValue(batchResult(4));
    const user = userEvent.setup();
    await user.click(screen.getByRole('tab', {name: 'Backtest'}));
    await user.type(screen.getByLabelText('First axis values'), '20, 30');
    await user.selectOptions(
      screen.getByLabelText('Sweep second axis'),
      'rsi_length'
    );
    await user.type(screen.getByLabelText('Second axis values'), '10, 20');
    await user.click(screen.getByRole('button', {name: 'Run sweep'}));
    await waitFor(() => void expect(batch).toHaveBeenCalledTimes(1));
    const request = batch.mock.calls[0]?.[0] as unknown as ScriptBatchRun;
    expect(request.runs).toHaveLength(4);
    expect(request.runs[0]?.script_id).toBe(SCRIPT);
    expect(request.runs[0]?.inputs).toMatchObject({
      ema_length: 20,
      rsi_length: 10,
    });
    expect(request.runs[3]?.inputs).toMatchObject({
      ema_length: 30,
      rsi_length: 20,
    });

    const heat = await screen.findByTestId('sweep-heatmap');
    const table = within(heat).getByRole('table');
    const rows = within(table).getAllByRole('row');
    // One header row and two value rows.
    expect(rows).toHaveLength(3);
    const [headerRow] = rows;
    expect(headerRow).toBeTruthy();
    expect(
      within(headerRow as HTMLElement).getByText('rsi_length →')
    ).toBeTruthy();
    expect(within(heat).getByText('100.00')).toBeTruthy();
    expect(within(heat).getByText('400.00')).toBeTruthy();
  });

  it('switches the metric without a second batch', async () => {
    const {ctx} = await renderPanel();
    const batch = vi
      .spyOn(ctx.clients.studies, 'runBatch')
      .mockResolvedValue(batchResult(2));
    const user = userEvent.setup();
    await user.click(screen.getByRole('tab', {name: 'Backtest'}));
    await user.type(screen.getByLabelText('First axis values'), '20, 30');
    await user.click(screen.getByRole('button', {name: 'Run sweep'}));
    await screen.findByTestId('sweep-heatmap');
    await user.selectOptions(screen.getByLabelText('Sweep metric'), 'sharpe');
    expect(screen.getByText('2.25')).toBeTruthy();
    expect(screen.queryByText('200.00')).toBeNull();
    expect(batch).toHaveBeenCalledTimes(1);
  });

  it('refuses an empty axis and a grid beyond the batch bound', async () => {
    const {ctx} = await renderPanel();
    const batch = vi
      .spyOn(ctx.clients.studies, 'runBatch')
      .mockResolvedValue(batchResult(4));
    const user = userEvent.setup();
    await user.click(screen.getByRole('tab', {name: 'Backtest'}));
    await user.click(screen.getByRole('button', {name: 'Run sweep'}));
    expect(await screen.findByText(/Enter the first axis values/)).toBeTruthy();
    await user.type(
      screen.getByLabelText('First axis values'),
      '10, 20, 30, 40'
    );
    await user.selectOptions(
      screen.getByLabelText('Sweep second axis'),
      'rsi_length'
    );
    await user.type(
      screen.getByLabelText('Second axis values'),
      '10, 20, 30, 40, 50'
    );
    await user.click(screen.getByRole('button', {name: 'Run sweep'}));
    expect(
      await screen.findByText(/at most 16 studies; this grid has 20/)
    ).toBeTruthy();
    expect(batch).not.toHaveBeenCalled();
  });
});
