/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Component tests for the additive multi wiring on the
 * strategy side: the History tab's Multi runs section listing the DEMO
 * multi-runs newest first and emitting the aggregate-report deep link,
 * and the `strategy.openSavedRun` subscription opening a stored run in
 * the Strategy Report panel.
 */

import {act, screen, waitFor} from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import {afterEach, describe, expect, it} from 'vitest';
import {
  createFakeContext,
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
 * Renders the strategy side panel and opens the History tab.
 * @return The rendered feature.
 */
async function renderHistory(): Promise<RenderedFeature> {
  rendered = await renderFeature(STRATEGY_FEATURE, 'side-panel');
  const user = userEvent.setup();
  await user.click(screen.getByRole('tab', {name: 'History'}));
  await screen.findByTestId('history-run-run_demo_3');
  return rendered;
}

describe('History tab multi runs', () => {
  it('lists the stored multi-runs newest first', async () => {
    await renderHistory();
    const rows = await screen.findAllByTestId(/^multi-run-row-/);
    expect(rows).toHaveLength(2);
    expect(rows[0]?.getAttribute('data-testid')).toBe(
      'multi-run-row-mrun_0000000000000002'
    );
    expect(rows[1]?.getAttribute('data-testid')).toBe(
      'multi-run-row-mrun_0000000000000001'
    );
    // The single-run table is untouched by the additive section.
    expect(screen.getAllByTestId(/^history-run-/)).toHaveLength(3);
  });

  it('emits the aggregate-report deep link', async () => {
    const {ctx} = await renderHistory();
    const user = userEvent.setup();
    await user.click(
      screen.getByTestId('multi-run-open-mrun_0000000000000001')
    );
    expect(ctx.emitted).toContainEqual({
      type: 'multi-backtest.openReport',
      payload: {runId: 'mrun_0000000000000001'},
    });
  });
});

describe('strategy.openSavedRun subscription', () => {
  it('opens the stored run in the Strategy Report', async () => {
    const ctx = createFakeContext();
    const shown: unknown[] = [];
    ctx.commands.register({
      id: 'shell.showPanel',
      title: 'Show a panel tab',
      run: args => {
        shown.push(args);
      },
    });
    rendered = await renderFeature(
      STRATEGY_FEATURE,
      'bottom-panel',
      'strategy.report',
      ctx
    );
    act(() => {
      ctx.events.emit('strategy.openSavedRun', {
        runId: 'run_demo_1',
        instrumentId: 'mock:perp:BTCUSD',
      });
    });
    await waitFor(() => {
      const picker = screen.getByLabelText('Report strategy');
      expect(picker).toHaveValue('saved:run_demo_1');
    });
    expect(screen.getByTestId('report-key-stats')).toBeTruthy();
    expect(shown).toEqual([{slot: 'bottom-panel', id: 'strategy.report'}]);
  });
});