/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Component tests for the History tab: the seeded DEMO
 * runs list newest first, opening one reaches the stored report through
 * the client, deleting one refreshes the list, and two runs compare side
 * by side. A second describe covers the stored report itself: the picker
 * offers the run, its report renders and the properties stay closed.
 */

import {render, screen, waitFor, within} from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import {afterEach, describe, expect, it, vi} from 'vitest';
import {
  createFakeContext,
  renderFeature,
  type RenderedFeature,
} from '../trading/testing/fake-context';
import {StrategyReportPanel} from './strategy-report-panel';
import {createStrategyController} from './strategy-store';
import {STRATEGY_FEATURE} from './index';

let rendered: RenderedFeature | null = null;

afterEach(() => {
  rendered?.dispose();
  rendered = null;
  vi.restoreAllMocks();
});

/**
 * Renders the panel, opens the History tab and waits for the runs.
 * @return Rendered feature.
 */
async function renderHistory(): Promise<RenderedFeature> {
  rendered = await renderFeature(STRATEGY_FEATURE, 'side-panel');
  const user = userEvent.setup();
  await user.click(screen.getByRole('tab', {name: 'History'}));
  await screen.findByTestId('history-run-run_demo_3');
  return rendered;
}

describe('History tab', () => {
  it('lists the stored runs newest first', async () => {
    await renderHistory();
    const rows = screen.getAllByTestId(/^history-run-/);
    expect(rows).toHaveLength(3);
    expect(rows[0]?.getAttribute('data-testid')).toBe('history-run-run_demo_3');
    expect(rows[2]?.getAttribute('data-testid')).toBe('history-run-run_demo_1');
    const first = within(rows[0] as HTMLElement);
    expect(first.getByText('SMA Cross (sample)')).toBeTruthy();
    expect(first.getByText('mock:perp:BTCUSD')).toBeTruthy();
    expect(first.getByText('1h')).toBeTruthy();
  });

  it('opens a stored run through the client', async () => {
    const {ctx} = await renderHistory();
    const get = vi
      .spyOn(ctx.clients.strategy, 'getBacktestRun')
      .mockResolvedValue({
        run_id: 'run_demo_1',
        script_id: 'builtin:sma-cross-sample',
        version: 0,
        language: 'pine',
        instrument_id: 'mock:perp:BTCUSD',
        timeframe: '1h',
        created_at_ms: 0,
        settings: {},
        inputs: {},
        summary: {},
        report: {},
      });
    const user = userEvent.setup();
    const row = within(screen.getByTestId('history-run-run_demo_1'));
    await user.click(row.getByRole('button', {name: 'Open report'}));
    expect(get).toHaveBeenCalledWith('run_demo_1');
  });

  it('deletes a stored run and refreshes the list', async () => {
    await renderHistory();
    const user = userEvent.setup();
    const row = within(screen.getByTestId('history-run-run_demo_2'));
    await user.click(row.getByRole('button', {name: 'Delete'}));
    await waitFor(
      () =>
        void expect(screen.queryByTestId('history-run-run_demo_2')).toBeNull()
    );
    expect(screen.getAllByTestId(/^history-run-/)).toHaveLength(2);
  });

  it('compares two runs side by side', async () => {
    await renderHistory();
    const user = userEvent.setup();
    await user.click(
      within(screen.getByTestId('history-run-run_demo_3')).getByRole(
        'checkbox',
        {
          name: 'Compare SMA Cross (sample)',
        }
      )
    );
    await user.click(
      within(screen.getByTestId('history-run-run_demo_1')).getByRole(
        'checkbox',
        {
          name: 'Compare SMA Cross (sample)',
        }
      )
    );
    const compare = screen.getByTestId('history-compare');
    expect(compare).toBeEnabled();
    await user.click(compare);
    const view = await screen.findByTestId('run-comparison');
    expect(within(view).getByText('Comparing 2 runs')).toBeTruthy();
    // The parameter diff carries the two grids' fast and slow inputs.
    const params = within(view).getByRole('table', {name: 'Parameter diff'});
    expect(within(params).getByText('fast')).toBeTruthy();
    expect(within(params).getAllByText('15').length).toBeGreaterThan(0);
    expect(within(params).getAllByText('9').length).toBeGreaterThan(0);
    // The equity overlay draws one polyline per compared run.
    const overlay = screen.getByTestId('compare-equity');
    expect(overlay.querySelectorAll('polyline')).toHaveLength(2);
    await user.click(screen.getByTestId('compare-close'));
    expect(screen.queryByTestId('run-comparison')).toBeNull();
  });
});

describe('stored report', () => {
  it('shows the opened run and keeps its properties closed', async () => {
    const ctx = createFakeContext();
    const controller = createStrategyController(ctx);
    await controller.load();
    await controller.openSaved('run_demo_1');
    render(<StrategyReportPanel ctx={ctx} controller={controller} />);
    // The picker offers the stored run and selects it.
    const picker = screen.getByLabelText('Report strategy');
    const option = within(picker)
      .getByRole('option', {name: /SMA Cross \(sample\) \(history /})
      .getAttribute('value');
    expect(option).toBe('saved:run_demo_1');
    expect(picker).toHaveValue('saved:run_demo_1');
    // The stored report renders like a fresh one.
    expect(screen.getByTestId('report-key-stats')).toBeTruthy();
    // A stored run is immutable: the properties dialog stays closed.
    expect(
      screen.getByRole('button', {name: /Strategy properties/})
    ).toBeDisabled();
  });
});
