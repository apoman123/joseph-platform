/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Component tests for the side panel's multi-run history
 * list: the seeded DEMO runs newest first, the aggregate-report deep
 * link, the delete-and-refresh flow, the empty state and the list and
 * delete failure messages.
 */

import type {
  MultiClient,
  MultiRunItem,
  MultiRunRequest,
} from '@joseph/contracts';
import {render, screen, waitFor} from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import {describe, expect, it} from 'vitest';
import {
  createFakeContext,
  type FakeContext,
} from '../trading/testing/fake-context';
import {MultiHistoryList} from './multi-history';

/**
 * Renders the history list over a context.
 * @param ctx The fake context.
 */
function renderList(ctx: FakeContext): void {
  render(<MultiHistoryList ctx={ctx} />);
}

/** A multi client whose history is empty. */
class EmptyMultiClient implements MultiClient {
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
      run_id: 'mrun_empty0000000001',
      script_id: request.script_id,
      version: 0,
      status: 'pending' as const,
      created_at_ms: 1,
    };
  }

  /**
   * Answers nothing; the list never requests a status.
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
   * Lists nothing.
   * @return The empty list.
   */
  async listMultiRuns() {
    return {runs: []};
  }

  /**
   * Deletes nothing.
   * @return Completion.
   */
  async deleteMultiRun(): Promise<void> {}
}

/** One stored run the refusing client lists. */
const STORED_RUN: MultiRunItem = {
  run_id: 'mrun_0000000000000001',
  script_id: 'builtin:ema-trend-long',
  version: 0,
  language: 'pine',
  timeframe: '1h',
  from_ms: null,
  to_ms: null,
  status: 'complete',
  instruments: 2,
  completed: 2,
  failed: 0,
  created_at_ms: 2,
  updated_at_ms: 3,
  error: null,
};

/** A multi client whose history list or delete refuses. */
class RefusingMultiClient implements MultiClient {
  /** Whether the list refuses. */
  listFails = false;
  /** Whether the delete refuses. */
  deleteFails = false;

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
      run_id: 'mrun_refuse00000001',
      script_id: request.script_id,
      version: 0,
      status: 'pending' as const,
      created_at_ms: 1,
    };
  }

  /**
   * Answers nothing; the list never requests a status.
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
   * Lists the stored run, or refuses when the list is set to fail.
   * @return The history list.
   */
  async listMultiRuns() {
    if (this.listFails) throw new Error('multi history down');
    return {runs: [STORED_RUN]};
  }

  /**
   * Deletes the listed run, or refuses when the delete is set to fail.
   * @return Completion.
   */
  async deleteMultiRun(): Promise<void> {
    if (this.deleteFails) throw new Error('delete refused');
  }
}

describe('MultiHistoryList', () => {
  it('lists the seeded multi-runs newest first', async () => {
    const ctx = createFakeContext();
    renderList(ctx);
    const rows = await screen.findAllByTestId(/^multi-history-run-/);
    expect(rows).toHaveLength(2);
    expect(rows[0]?.getAttribute('data-testid')).toBe(
      'multi-history-run-mrun_0000000000000002'
    );
    expect(rows[1]?.getAttribute('data-testid')).toBe(
      'multi-history-run-mrun_0000000000000001'
    );
    // The newer run came from the perps preset: three instruments.
    expect(rows[0]?.textContent).toContain('builtin:rsi-reversion-short');
    expect(rows[0]?.textContent).toContain('3/3');
  });

  it('deep-links a row into the Multi Report', async () => {
    const ctx = createFakeContext();
    renderList(ctx);
    const user = userEvent.setup();
    await screen.findByTestId('multi-history-run-mrun_0000000000000001');
    await user.click(
      screen.getByTestId('multi-history-open-mrun_0000000000000001')
    );
    expect(ctx.emitted).toContainEqual({
      type: 'multi-backtest.openReport',
      payload: {runId: 'mrun_0000000000000001'},
    });
  });

  it('deletes a run and refreshes the list', async () => {
    const ctx = createFakeContext();
    renderList(ctx);
    const user = userEvent.setup();
    await screen.findByTestId('multi-history-run-mrun_0000000000000001');
    await user.click(
      screen.getByTestId('multi-history-delete-mrun_0000000000000001')
    );
    await waitFor(
      () =>
        void expect(
          screen.queryByTestId('multi-history-run-mrun_0000000000000001')
        ).toBeNull()
    );
    expect(screen.getAllByTestId(/^multi-history-run-/)).toHaveLength(1);
  });

  it('invites the reader when no multi-run is stored', async () => {
    const ctx = createFakeContext({clients: {multi: new EmptyMultiClient()}});
    renderList(ctx);
    expect(await screen.findByText('No multi-runs')).toBeTruthy();
  });

  it('surfaces a failed history load', async () => {
    const client = new RefusingMultiClient();
    client.listFails = true;
    const ctx = createFakeContext({clients: {multi: client}});
    renderList(ctx);
    expect(await screen.findByRole('alert')).toHaveTextContent(
      'multi history down'
    );
  });

  it('surfaces a failed delete and re-enables the button', async () => {
    const client = new RefusingMultiClient();
    client.deleteFails = true;
    const ctx = createFakeContext({clients: {multi: client}});
    renderList(ctx);
    const user = userEvent.setup();
    await screen.findByTestId('multi-history-run-mrun_0000000000000001');
    await user.click(
      screen.getByTestId('multi-history-delete-mrun_0000000000000001')
    );
    expect(await screen.findByText('delete refused')).toBeTruthy();
    expect(
      screen.getByTestId('multi-history-delete-mrun_0000000000000001')
    ).toBeEnabled();
  });
});
