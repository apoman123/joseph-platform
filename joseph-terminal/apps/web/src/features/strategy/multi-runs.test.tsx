/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Component tests for the additive multi wiring on the
 * strategy side: the History tab's Multi runs section listing the DEMO
 * multi-runs newest first and emitting the aggregate-report deep link
 * (and its list failure), the `strategy.openSavedRun` subscription
 * opening a stored run in the Strategy Report panel, including a
 * refused panel request.
 */

import type {MultiClient, MultiRunRequest} from '@joseph/contracts';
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

/** A multi client whose history list refuses. */
class DownMultiClient implements MultiClient {
  /**
   * Answers the catalogue with no groups.
   * @return The empty catalogue.
   */
  async listInstrumentGroups() {
    return {presets: [], user_groups: [], as_of_ms: 1};
  }

  /**
   * Resolves nothing.
   * @param groupId The group id.
   * @return An empty resolution.
   */
  async resolveGroup(groupId: string) {
    return {group_id: groupId, members: [], resolved_at_ms: 1, rule: {}};
  }

  /**
   * Launches nothing.
   * @param request The request.
   * @return A pending launch record.
   */
  async launchMultiRun(request: MultiRunRequest) {
    return {
      run_id: 'mrun_down00000000001',
      script_id: request.script_id,
      version: 0,
      status: 'pending' as const,
      created_at_ms: 1,
    };
  }

  /**
   * Answers nothing; the tab never requests a status.
   * @return Never resolves with a run.
   */
  async multiRunStatus(): Promise<never> {
    throw new Error('unknown multi backtest run');
  }

  /**
   * Cancels nothing; the view never cancels.
   * @return Never resolves with a run.
   */
  async cancelMultiRun(): Promise<never> {
    throw new Error('unknown multi backtest run');
  }

  /**
   * Refuses every list.
   * @return Never resolves with a list.
   */
  async listMultiRuns(): Promise<never> {
    throw new Error('multi history down');
  }

  /**
   * Deletes nothing.
   * @return Completion.
   */
  async deleteMultiRun(): Promise<void> {}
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

  it('surfaces a failed multi-run list', async () => {
    const ctx = createFakeContext({clients: {multi: new DownMultiClient()}});
    rendered = await renderFeature(
      STRATEGY_FEATURE,
      'side-panel',
      'strategy',
      ctx
    );
    const user = userEvent.setup();
    await user.click(screen.getByRole('tab', {name: 'History'}));
    expect(await screen.findByText('multi history down')).toBeTruthy();
    expect(screen.getByTestId('multi-runs')).toBeInTheDocument();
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

  it('swallows a refused panel request', async () => {
    const ctx = createFakeContext();
    ctx.commands.register({
      id: 'shell.showPanel',
      title: 'Show a panel tab',
      run: async () => {
        throw new Error('panel refused');
      },
    });
    rendered = await renderFeature(
      STRATEGY_FEATURE,
      'bottom-panel',
      'strategy.report',
      ctx
    );
    // The saved run still opens; the refused panel command must not
    // escape as an unhandled rejection.
    act(() => {
      ctx.events.emit('strategy.openSavedRun', {
        runId: 'run_demo_2',
        instrumentId: 'mock:perp:ETHUSD',
      });
    });
    await waitFor(() => {
      const picker = screen.getByLabelText('Report strategy');
      expect(picker).toHaveValue('saved:run_demo_2');
    });
  });
});
