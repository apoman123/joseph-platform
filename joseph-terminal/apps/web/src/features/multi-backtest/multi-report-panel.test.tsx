/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Component tests for the Multi Report bottom panel: the
 * deep-linked run fetch over the DEMO seeded history, the Summary tab
 * sections (headline tiles, leaderboard, contribution and breakdown
 * tables, P&L bars, correlation grid, tags, exposure, open trades and
 * drawdowns), the pooled-equity chart with its truncated flag, the
 * per-symbol tab with its Strategy Report deep links, sorting and chart
 * fallback, and the error, invalid-bundle and incomplete-run states.
 */

import {buildDemoMultiBundle} from '@joseph/mock-provider';
import type {
  MultiBundle,
  MultiClient,
  MultiRun,
  MultiRunLaunch,
  MultiRunRequest,
} from '@joseph/contracts';
import {act, fireEvent, screen, waitFor} from '@testing-library/react';
import {afterEach, describe, expect, it} from 'vitest';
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
});

/**
 * Builds one scripted multi-run.
 * @param runId The run id.
 * @param status The run status.
 * @param aggregate The aggregate bundle, or null.
 * @param outcomes The outcome entries.
 * @return The stored run.
 */
function scriptedRun(
  runId: string,
  status: MultiRun['status'],
  aggregate: MultiBundle | null,
  outcomes: MultiRun['outcomes']
): MultiRun {
  const selected = ['mock:perp:BTCUSD', 'mock:perp:ETHUSD'];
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
    resolution: null,
    periods_per_year: null,
    outcomes,
    aggregate,
    warnings: [],
  };
}

/**
 * Builds the DEMO bundle for the two stub instruments.
 * @return The synthetic bundle.
 */
function demoBundle(): MultiBundle {
  return buildDemoMultiBundle({
    instrumentIds: ['mock:perp:BTCUSD', 'mock:perp:ETHUSD'],
    scriptId: 'builtin:ema-trend-long',
    tf: '1h',
    fromMs: 0,
    toMs: 86_400_000,
    accountCurrency: 'USD',
  });
}

/** A multi client answering the report panel from one scripted run. */
class StubReportClient implements MultiClient {
  /**
   * Creates the stub.
   * @param run The scripted run; null rejects the status fetch.
   */
  constructor(readonly run: MultiRun | null) {}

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
   * Launches the scripted run.
   * @param request The request.
   * @return The pending launch record.
   */
  async launchMultiRun(request: MultiRunRequest): Promise<MultiRunLaunch> {
    return {
      run_id: 'mrun_stub000000000001',
      script_id: request.script_id,
      version: 0,
      status: 'pending',
      created_at_ms: 1,
    };
  }

  /**
   * Answers the status fetch with the scripted run.
   * @return The scripted run.
   */
  async multiRunStatus(): Promise<MultiRun> {
    if (this.run === null) throw new Error('engine offline');
    return this.run;
  }

  /**
   * Cancels nothing; the report panel never cancels.
   * @return The scripted run.
   */
  async cancelMultiRun(): Promise<MultiRun> {
    if (this.run === null) throw new Error('engine offline');
    return this.run;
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
 * Renders the Multi Report bottom panel over a context.
 * @param ctx The fake context.
 * @return The render result.
 */
async function renderReport(ctx: FakeContext): Promise<RenderedFeature> {
  rendered = await renderFeature(
    MULTI_BACKTEST_FEATURE,
    'bottom-panel',
    'multi.report',
    ctx
  );
  return rendered;
}

describe('Multi Report panel', () => {
  it('invites the reader to open a run when none is requested', async () => {
    await renderReport(createFakeContext());
    expect(screen.getByText('No multi-run open')).toBeTruthy();
  });

  it('renders the summary of the deep-linked DEMO run', async () => {
    const ctx = createFakeContext();
    await renderReport(ctx);
    act(() => {
      ctx.events.emit('multi-backtest.openReport', {
        runId: 'mrun_0000000000000001',
      });
    });
    await screen.findByTestId('report-summary');
    // Headline tiles.
    expect(screen.getByTestId('report-headline')).toHaveTextContent('Net P&L');
    // Leaderboard.
    const netPnl = screen.getByTestId('leaderboard-net_pnl');
    expect(netPnl).toHaveTextContent('Net P&L');
    expect(netPnl).toHaveTextContent('mock:perp:');
    // Contribution and breakdown tables.
    expect(screen.getByTestId('report-contributions-symbols')).toBeTruthy();
    expect(screen.getByTestId('report-contributions-sectors')).toBeTruthy();
    expect(screen.getByTestId('report-breakdown-asset-class')).toBeTruthy();
    // P&L bars.
    expect(screen.getByTestId('report-pnl-daily')).toBeTruthy();
    // Correlation grid over the two seeded instruments.
    expect(
      screen.getByTestId('correlation-cell-mock:perp:BTCUSD-mock:perp:ETHUSD')
    ).toHaveTextContent('0.15');
    expect(
      screen.getByTestId('correlation-cell-mock:perp:BTCUSD-mock:perp:BTCUSD')
    ).toHaveTextContent('1.00');
    expect(screen.getByTestId('correlation-summary')).toHaveTextContent(
      'Average pairwise 15% · diversification 85%'
    );
    // Pooled equity chart without the truncated note.
    expect(screen.getByTestId('pooled-equity-chart')).toBeTruthy();
    expect(screen.getByTestId('pooled-equity-line')).toBeTruthy();
    expect(screen.queryByTestId('pooled-equity-truncated')).toBeNull();
    // Tags, exposure, open trades and drawdowns.
    expect(screen.getByTestId('report-tags-exit')).toBeTruthy();
    expect(screen.getByTestId('report-tags-direction')).toBeTruthy();
    expect(screen.getByTestId('report-exposure')).toBeTruthy();
    expect(screen.getByTestId('report-open-trades')).toBeTruthy();
    expect(screen.getByTestId('report-drawdown')).toBeTruthy();
  });

  it('deep-links the per-symbol rows into the stored Strategy Reports', async () => {
    const ctx = createFakeContext();
    await renderReport(ctx);
    act(() => {
      ctx.events.emit('multi-backtest.openReport', {
        runId: 'mrun_0000000000000001',
      });
    });
    await screen.findByTestId('report-summary');
    fireEvent.click(screen.getByTestId('report-tab-per-symbol'));
    expect(screen.getByTestId('per-symbol-mock:perp:BTCUSD')).toBeTruthy();
    // The completed outcome deep-links its stored run.
    fireEvent.click(screen.getByTestId('open-report-mock:perp:BTCUSD'));
    expect(ctx.emitted).toContainEqual({
      type: 'strategy.openSavedRun',
      payload: {
        runId: 'run_demo_multi_1',
        instrumentId: 'mock:perp:BTCUSD',
      },
    });
    // The chart fallback selects the instrument.
    fireEvent.click(screen.getByTestId('show-chart-mock:perp:ETHUSD'));
    expect(ctx.selectionStore.get().instrumentId).toBe('mock:perp:ETHUSD');
    // Sorting marks the active column and flips its direction.
    fireEvent.click(screen.getByTestId('sort-net_pnl'));
    expect(screen.getByTestId('sort-net_pnl')).toHaveTextContent('Net P&L ▼');
    fireEvent.click(screen.getByTestId('sort-net_pnl'));
    expect(screen.getByTestId('sort-net_pnl')).toHaveTextContent('Net P&L ▲');
  });

  it('surfaces the truncated flag of a stride-sampled pooled curve', async () => {
    const bundle = demoBundle();
    const truncated = {
      ...bundle,
      pooled_equity: {...bundle.pooled_equity, truncated: true},
    };
    const ctx = createFakeContext({
      clients: {
        multi: new StubReportClient(
          scriptedRun('mrun_stub000000000001', 'complete', truncated, [])
        ),
      },
    });
    await renderReport(ctx);
    act(() => {
      ctx.events.emit('multi-backtest.openReport', {
        runId: 'mrun_stub000000000001',
      });
    });
    await screen.findByTestId('pooled-equity-truncated');
    expect(screen.getByTestId('pooled-equity-line')).toBeTruthy();
  });

  it('notes an empty pooled-equity point set', async () => {
    const bundle = demoBundle();
    const empty = {
      ...bundle,
      pooled_equity: {points: [], truncated: false},
    };
    const ctx = createFakeContext({
      clients: {
        multi: new StubReportClient(
          scriptedRun('mrun_stub000000000001', 'complete', empty, [])
        ),
      },
    });
    await renderReport(ctx);
    act(() => {
      ctx.events.emit('multi-backtest.openReport', {
        runId: 'mrun_stub000000000001',
      });
    });
    await screen.findByTestId('pooled-equity-empty');
    expect(screen.queryByTestId('pooled-equity-line')).toBeNull();
  });

  it('surfaces a failed run fetch', async () => {
    const ctx = createFakeContext({
      clients: {multi: new StubReportClient(null)},
    });
    await renderReport(ctx);
    act(() => {
      ctx.events.emit('multi-backtest.openReport', {
        runId: 'mrun_stub000000000001',
      });
    });
    await screen.findByTestId('multi-report-error');
    expect(screen.getByTestId('multi-report-error')).toHaveTextContent(
      'engine offline'
    );
  });

  it('flags an aggregate bundle that fails contract validation', async () => {
    const ctx = createFakeContext({
      clients: {
        multi: new StubReportClient(
          scriptedRun(
            'mrun_stub000000000001',
            'complete',
            {headline: {}} as unknown as MultiBundle,
            []
          )
        ),
      },
    });
    await renderReport(ctx);
    act(() => {
      ctx.events.emit('multi-backtest.openReport', {
        runId: 'mrun_stub000000000001',
      });
    });
    await screen.findByTestId('multi-report-invalid');
  });

  it('warns while the deep-linked run has not completed', async () => {
    const ctx = createFakeContext({
      clients: {
        multi: new StubReportClient(
          scriptedRun('mrun_stub000000000001', 'running', null, [])
        ),
      },
    });
    await renderReport(ctx);
    act(() => {
      ctx.events.emit('multi-backtest.openReport', {
        runId: 'mrun_stub000000000001',
      });
    });
    await waitFor(() => {
      expect(screen.getByTestId('multi-report-incomplete')).toHaveTextContent(
        'running'
      );
    });
  });
});
