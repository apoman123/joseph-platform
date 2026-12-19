/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Component tests for the multi-backtest progress view:
 * the 1 s poll of the launched run under fake timers, the per-instrument
 * rows with their statuses and error entries, the completed rows' run-id
 * deep links (`strategy.openSavedRun`) and the aggregate-report deep
 * link (`multi-backtest.openReport`), the cancel control that stops the
 * working run, plus the failed job and the refused poll.
 */

import type {
  MultiClient,
  MultiRun,
  MultiRunLaunch,
  MultiRunRequest,
} from '@joseph/contracts';
import {act, fireEvent, screen} from '@testing-library/react';
import {afterEach, describe, expect, it, vi} from 'vitest';
import {
  createFakeContext,
  renderFeature,
  type FakeContext,
  type RenderedFeature,
} from '../trading/testing/fake-context';
import {MULTI_BACKTEST_FEATURE} from './index';

let rendered: RenderedFeature | null = null;

afterEach(() => {
  rendered?.dispose();
  rendered = null;
  vi.useRealTimers();
  vi.restoreAllMocks();
});

/**
 * Builds one scripted multi-run status.
 * @param runId The run id.
 * @param status The run status.
 * @param outcomes The outcome entries.
 * @param selected The resolved selection.
 * @return The stored run.
 */
function scriptedRun(
  runId: string,
  status: MultiRun['status'],
  outcomes: MultiRun['outcomes'],
  selected: string[]
): MultiRun {
  return {
    run_id: runId,
    script_id: 'builtin:ema-trend-long',
    version: 0,
    language: 'pine',
    timeframe: '1h',
    from_ms: null,
    to_ms: null,
    status,
    created_at_ms: 1,
    updated_at_ms: 1,
    error: null,
    settings: {},
    inputs: {},
    selection: {
      instrument_ids: selected,
      group_ids: [],
      group_top_n: null,
      watchlist_ids: [],
    },
    resolution: {
      instrument_ids: selected,
      groups: [],
      watchlists: [],
      selected,
    },
    periods_per_year: null,
    outcomes,
    aggregate: null,
    warnings: [],
  };
}

/** A multi client answering from a scripted status sequence. */
class StubMultiClient implements MultiClient {
  /** Poll answers served so far. */
  calls = 0;
  /** Launch requests it received. */
  readonly launches: MultiRunRequest[] = [];
  /** Cancel requests it received. */
  readonly cancels: string[] = [];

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
    return {
      group_id: groupId,
      members: [],
      resolved_at_ms: 1,
      rule: {},
    };
  }

  /**
   * Launches the tracked run.
   * @param request The request.
   * @return The pending launch record.
   */
  async launchMultiRun(request: MultiRunRequest): Promise<MultiRunLaunch> {
    this.launches.push(request);
    return {
      run_id: 'mrun_progress_stub0001',
      script_id: request.script_id,
      version: 0,
      status: 'pending',
      created_at_ms: 1,
    };
  }

  /**
   * Answers the next scripted status.
   * @param runId The run id.
   * @return The scripted status.
   */
  async multiRunStatus(runId: string): Promise<MultiRun> {
    const selected = ['mock:perp:BTCUSD', 'mock:perp:ETHUSD'];
    const sequence: MultiRun[] = [
      scriptedRun(runId, 'pending', [], selected),
      scriptedRun(runId, 'running', [], selected),
      scriptedRun(
        runId,
        'complete',
        [
          {
            instrument_id: 'mock:perp:BTCUSD',
            run_id: 'run_single_aaa1',
            result: null,
            error: null,
          },
          {
            instrument_id: 'mock:perp:ETHUSD',
            run_id: null,
            result: null,
            error: 'no bars in range',
          },
        ],
        selected
      ),
    ];
    const index = Math.min(this.calls, sequence.length - 1);
    const status =
      sequence[index] ?? scriptedRun(runId, 'pending', [], selected);
    this.calls += 1;
    return status;
  }

  /**
   * Cancels the tracked run.
   * @param runId The run id.
   * @return The cancelled run.
   */
  async cancelMultiRun(runId: string): Promise<MultiRun> {
    this.cancels.push(runId);
    return scriptedRun(
      runId,
      'cancelled',
      [],
      ['mock:perp:BTCUSD', 'mock:perp:ETHUSD']
    );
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

/**
 * Renders the side panel over the stub and returns the context.
 * @param stub The stub client to inject.
 * @return The fake context.
 */
async function renderProgress(stub: StubMultiClient): Promise<FakeContext> {
  const ctx = createFakeContext({clients: {multi: stub}});
  // The mount-time catalogue loads resolve as microtasks; act keeps them
  // inside the React batch.
  await act(async () => {
    rendered = await renderFeature(
      MULTI_BACKTEST_FEATURE,
      'side-panel',
      'multi-backtest',
      ctx
    );
  });
  return ctx;
}

/**
 * Advances the fake clock and flushes the microtasks it triggers.
 * @param ms Milliseconds to advance.
 * @return Resolves once the clock and the queue settled.
 */
async function advance(ms: number): Promise<void> {
  await act(async () => void (await vi.advanceTimersByTimeAsync(ms)));
}

describe('MultiProgress', () => {
  it('selects, launches, polls to completion and deep-links the outcomes', async () => {
    vi.useFakeTimers();
    const stub = new StubMultiClient();
    const ctx = await renderProgress(stub);
    // The picker search is debounced on its own timer.
    fireEvent.change(screen.getByLabelText('Search instruments'), {
      target: {value: 'USD'},
    });
    await advance(150);
    expect(
      screen.getByTestId('picker-result-mock:perp:BTCUSD')
    ).toBeInTheDocument();
    fireEvent.click(screen.getByTestId('picker-check-mock:perp:BTCUSD'));
    fireEvent.click(screen.getByTestId('picker-check-mock:perp:ETHUSD'));
    expect(screen.getByTestId('picker-selection-count')).toHaveTextContent('2');
    await act(async () => {
      fireEvent.click(screen.getByTestId('multi-run'));
    });
    // The launch resolves and the first status fetch lands: pending.
    await advance(0);
    await advance(0);
    expect(screen.getByTestId('multi-progress-status').textContent).toContain(
      'pending'
    );
    expect(
      screen.getByTestId('multi-progress-row-mock:perp:ETHUSD')
    ).toHaveAttribute('data-status', 'pending');
    // Poll 1: running; the rows stay pending until their outcome lands.
    await advance(1000);
    expect(screen.getByTestId('multi-progress-status').textContent).toContain(
      'running'
    );
    // Poll 2: complete with one failed instrument.
    await advance(1000);
    const headline =
      screen.getByTestId('multi-progress-status').textContent ?? '';
    expect(headline).toContain('complete');
    expect(headline).toContain('1/2 complete');
    expect(headline).toContain('1 failed');
    expect(
      screen.getByTestId('multi-progress-row-mock:perp:BTCUSD')
    ).toHaveAttribute('data-status', 'complete');
    expect(
      screen.getByTestId('multi-progress-row-mock:perp:ETHUSD')
    ).toHaveAttribute('data-status', 'failed');
    expect(
      screen.getByTestId('multi-progress-error-mock:perp:ETHUSD')
    ).toHaveTextContent('no bars in range');
    expect(
      screen.getByTestId('multi-progress-run-mock:perp:BTCUSD')
    ).toHaveTextContent('run_single_aaa1');
    expect(stub.calls).toBe(3);
    // The completed row deep-links its stored single run.
    fireEvent.click(screen.getByTestId('multi-progress-open-mock:perp:BTCUSD'));
    expect(ctx.emitted).toContainEqual({
      type: 'strategy.openSavedRun',
      payload: {
        runId: 'run_single_aaa1',
        instrumentId: 'mock:perp:BTCUSD',
      },
    });
    // The finished run offers the aggregate report deep link.
    fireEvent.click(screen.getByTestId('multi-progress-open-report'));
    expect(ctx.emitted).toContainEqual({
      type: 'multi-backtest.openReport',
      payload: {runId: 'mrun_progress_stub0001'},
    });
    // Polling stopped at completion.
    await advance(5000);
    expect(stub.calls).toBe(3);
  });

  it('shows the job-level error of a failed run', async () => {
    vi.useFakeTimers();
    const stub = new StubMultiClient();
    // The run fails at the job level once it would have run.
    const original = stub.multiRunStatus.bind(stub);
    vi.spyOn(stub, 'multiRunStatus').mockImplementation(async runId => {
      const status = await original(runId);
      return status.status === 'running'
        ? {...status, status: 'failed', error: 'batch cancelled'}
        : status;
    });
    await renderProgress(stub);
    fireEvent.change(screen.getByLabelText('Search instruments'), {
      target: {value: 'USD'},
    });
    await advance(150);
    fireEvent.click(screen.getByTestId('picker-check-mock:perp:BTCUSD'));
    await act(async () => {
      fireEvent.click(screen.getByTestId('multi-run'));
    });
    await advance(0);
    await advance(1000);
    expect(screen.getByTestId('multi-progress-run-error')).toHaveTextContent(
      'batch cancelled'
    );
    expect(screen.getByTestId('multi-progress-status').textContent).toContain(
      'failed'
    );
    // A failed run stops polling.
    await advance(5000);
    expect(stub.calls).toBe(2);
  });

  it('surfaces a refused poll and stops after it', async () => {
    vi.useFakeTimers();
    const stub = new StubMultiClient();
    let calls = 0;
    const original = stub.multiRunStatus.bind(stub);
    // The first fetch answers pending; every later poll refuses.
    vi.spyOn(stub, 'multiRunStatus').mockImplementation(async runId => {
      calls += 1;
      return calls === 1
        ? original(runId)
        : Promise.reject(new Error('poll failed'));
    });
    await renderProgress(stub);
    fireEvent.change(screen.getByLabelText('Search instruments'), {
      target: {value: 'USD'},
    });
    await advance(150);
    fireEvent.click(screen.getByTestId('picker-check-mock:perp:BTCUSD'));
    await act(async () => {
      fireEvent.click(screen.getByTestId('multi-run'));
    });
    await advance(0);
    await advance(0);
    expect(screen.getByTestId('multi-progress-status').textContent).toContain(
      'pending'
    );
    // The next poll refuses; the view keeps the last run and shows the
    // request error.
    await advance(1000);
    expect(screen.getByTestId('multi-progress-error')).toHaveTextContent(
      'poll failed'
    );
    expect(screen.getByTestId('multi-progress-status').textContent).toContain(
      'pending'
    );
    // The refused poll did not schedule another one.
    await advance(5000);
    expect(calls).toBe(2);
  });

  it('cancels the working run and stops polling at cancelled', async () => {
    vi.useFakeTimers();
    const stub = new StubMultiClient();
    const original = stub.multiRunStatus.bind(stub);
    let cancelled = false;
    vi.spyOn(stub, 'multiRunStatus').mockImplementation(async runId => {
      const status = await original(runId);
      return cancelled
        ? scriptedRun(
            runId,
            'cancelled',
            [],
            ['mock:perp:BTCUSD', 'mock:perp:ETHUSD']
          )
        : status;
    });
    vi.spyOn(stub, 'cancelMultiRun').mockImplementation(async runId => {
      stub.cancels.push(runId);
      cancelled = true;
      return scriptedRun(
        runId,
        'cancelled',
        [],
        ['mock:perp:BTCUSD', 'mock:perp:ETHUSD']
      );
    });
    await renderProgress(stub);
    fireEvent.change(screen.getByLabelText('Search instruments'), {
      target: {value: 'USD'},
    });
    await advance(150);
    fireEvent.click(screen.getByTestId('picker-check-mock:perp:BTCUSD'));
    await act(async () => {
      fireEvent.click(screen.getByTestId('multi-run'));
    });
    await advance(0);
    await advance(0);
    // The cancel control appears while the run works.
    expect(screen.getByTestId('multi-progress-cancel')).toBeEnabled();
    await act(async () => {
      fireEvent.click(screen.getByTestId('multi-progress-cancel'));
    });
    expect(stub.cancels).toEqual(['mrun_progress_stub0001']);
    // The next poll answers cancelled: the headline flips, the control
    // goes away and polling stops.
    await advance(1000);
    expect(screen.getByTestId('multi-progress-status').textContent).toContain(
      'cancelled'
    );
    expect(screen.queryByTestId('multi-progress-cancel')).toBeNull();
    await advance(5000);
    expect(stub.calls).toBe(2);
  });

  it('surfaces a failed cancel and keeps the run working', async () => {
    vi.useFakeTimers();
    const stub = new StubMultiClient();
    vi.spyOn(stub, 'cancelMultiRun').mockRejectedValue(
      new Error('cancel refused')
    );
    await renderProgress(stub);
    fireEvent.change(screen.getByLabelText('Search instruments'), {
      target: {value: 'USD'},
    });
    await advance(150);
    fireEvent.click(screen.getByTestId('picker-check-mock:perp:BTCUSD'));
    await act(async () => {
      fireEvent.click(screen.getByTestId('multi-run'));
    });
    await advance(0);
    await advance(0);
    await act(async () => {
      fireEvent.click(screen.getByTestId('multi-progress-cancel'));
    });
    expect(screen.getByTestId('multi-progress-cancel-error')).toHaveTextContent(
      'cancel refused'
    );
    // The run keeps working and the control comes back.
    expect(screen.getByTestId('multi-progress-cancel')).toBeEnabled();
    expect(screen.getByTestId('multi-progress-status').textContent).toContain(
      'pending'
    );
  });
});
