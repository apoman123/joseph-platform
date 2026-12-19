/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Component tests for the multi-backtest launch control:
 * the script catalog select, the reused Strategy Properties dialog
 * (range validation; capital, costs, the property overrides and the range
 * reaching the launch request, the base currency pooling as the account
 * currency), the script, timeframe and closed-bars controls reaching the
 * launch request and the engine's launch refusals (the 409 running cap
 * and the 422 empty selection) as user-facing errors.
 */

import {
  ApiError,
  type MultiRunLaunch,
  type MultiRunRequest,
} from '@joseph/contracts';
import {fireEvent, screen, waitFor, within} from '@testing-library/react';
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
  vi.restoreAllMocks();
});

/**
 * Renders the side panel over a fake context.
 * @return The context behind the render.
 */
async function renderLaunch(): Promise<FakeContext> {
  const ctx = createFakeContext();
  rendered = await renderFeature(
    MULTI_BACKTEST_FEATURE,
    'side-panel',
    'multi-backtest',
    ctx
  );
  return ctx;
}

/**
 * Selects the DEMO BTCUSD perpetual through the picker search.
 * @return Resolves once it is selected.
 */
async function selectBtc(): Promise<void> {
  fireEvent.change(screen.getByLabelText('Search instruments'), {
    target: {value: 'BTC'},
  });
  await waitFor(
    () =>
      void expect(
        screen.getByTestId('picker-result-mock:perp:BTCUSD')
      ).toBeInTheDocument()
  );
  fireEvent.click(screen.getByTestId('picker-check-mock:perp:BTCUSD'));
}

/**
 * Records the launch requests and answers them with a pending run.
 * @param ctx The context whose multi client launches.
 * @return The recorded requests.
 */
function recordLaunches(ctx: FakeContext): MultiRunRequest[] {
  const requests: MultiRunRequest[] = [];
  vi.spyOn(ctx.multi, 'launchMultiRun').mockImplementation(
    async (request: MultiRunRequest): Promise<MultiRunLaunch> => {
      requests.push(request);
      return {
        run_id: 'mrun_00000000000000aa',
        script_id: request.script_id,
        version: 0,
        status: 'pending',
        created_at_ms: 1,
      };
    }
  );
  return requests;
}

describe('MultiLaunch', () => {
  it('lists the strategy catalog and gates the run button', async () => {
    await renderLaunch();
    const select = screen.getByLabelText('Strategy script');
    await waitFor(
      () =>
        void expect(
          within(select).getByText('EMA Trend Long')
        ).toBeInTheDocument()
    );
    // The first enabled script is preselected.
    expect(select).toHaveValue('builtin:ema-trend-long');
    expect(screen.getByTestId('multi-run')).toBeDisabled();
    await selectBtc();
    expect(screen.getByTestId('multi-run')).toBeEnabled();
  });

  it('carries the script, timeframe and closed bars into the request', async () => {
    const ctx = await renderLaunch();
    const requests = recordLaunches(ctx);
    await waitFor(
      () =>
        void expect(screen.getByLabelText('Strategy script')).toHaveValue(
          'builtin:ema-trend-long'
        )
    );
    fireEvent.change(screen.getByLabelText('Strategy script'), {
      target: {value: 'builtin:rsi-reversion-short'},
    });
    fireEvent.change(screen.getByLabelText('Timeframe'), {
      target: {value: '4h'},
    });
    fireEvent.change(screen.getByTestId('multi-bars'), {
      target: {value: '120'},
    });
    await selectBtc();
    fireEvent.click(screen.getByTestId('multi-run'));
    await waitFor(() => void expect(requests).toHaveLength(1));
    expect(requests[0]).toMatchObject({
      script_id: 'builtin:rsi-reversion-short',
      tf: '4h',
      limit: 120,
      instrument_ids: ['mock:perp:BTCUSD'],
    });
  });

  it('validates the backtest range in the properties dialog', async () => {
    await renderLaunch();
    fireEvent.click(screen.getByTestId('multi-properties'));
    const dialog = screen.getByRole('dialog');
    const from = within(dialog).getByLabelText('Backtest from');
    const to = within(dialog).getByLabelText('Backtest to');
    fireEvent.change(from, {target: {value: '2026-06-01T00:00'}});
    fireEvent.change(to, {target: {value: '2026-01-01T00:00'}});
    expect(screen.getByRole('alert')).toHaveTextContent(
      'The backtest range must end after it starts.'
    );
    expect(within(dialog).getByRole('button', {name: 'OK'})).toBeDisabled();
    fireEvent.change(to, {target: {value: '2026-12-01T00:00'}});
    expect(within(dialog).getByRole('button', {name: 'OK'})).toBeEnabled();
    fireEvent.click(within(dialog).getByRole('button', {name: 'OK'}));
    await waitFor(
      () => void expect(screen.queryByRole('dialog')).not.toBeInTheDocument()
    );
    expect(screen.getByTestId('multi-settings-summary')).toHaveTextContent(
      '2026-06-01 → 2026-12-01'
    );
  });

  it('maps the applied properties onto the launch request', async () => {
    const ctx = await renderLaunch();
    const requests = recordLaunches(ctx);
    fireEvent.click(screen.getByTestId('multi-properties'));
    const dialog = screen.getByRole('dialog');
    fireEvent.change(within(dialog).getByLabelText('Initial capital'), {
      target: {value: '25000'},
    });
    fireEvent.change(within(dialog).getByLabelText('Commission'), {
      target: {value: '0.5'},
    });
    fireEvent.change(within(dialog).getByLabelText('Order size'), {
      target: {value: '5'},
    });
    fireEvent.change(within(dialog).getByLabelText('Pyramiding (orders)'), {
      target: {value: '2'},
    });
    fireEvent.change(within(dialog).getByLabelText('Backtest from'), {
      target: {value: '2026-01-01T00:00'},
    });
    fireEvent.change(within(dialog).getByLabelText('Backtest to'), {
      target: {value: '2026-06-01T00:00'},
    });
    fireEvent.click(within(dialog).getByRole('button', {name: 'OK'}));
    await selectBtc();
    fireEvent.click(screen.getByTestId('multi-run'));
    await waitFor(() => void expect(requests).toHaveLength(1));
    expect(requests[0]).toMatchObject({
      script_id: 'builtin:ema-trend-long',
      tf: '1h',
      limit: 500,
      instrument_ids: ['mock:perp:BTCUSD'],
      from_ms: Date.parse('2026-01-01T00:00:00Z'),
      to_ms: Date.parse('2026-06-01T00:00:00Z'),
      initial_equity: 25_000,
    });
    // A percent commission is exactly 100 bps per percent.
    expect(requests[0]?.commission_bps).toBeCloseTo(50, 6);
    // The dialog's overrides ride into every instrument run.
    expect(requests[0]?.strategy_properties).toEqual({
      initial_capital: 25_000,
      default_qty_value: 5,
      pyramiding: 2,
      commission_value: 0.5,
    });
  });

  it('keeps the base currency out of the strategy properties', async () => {
    const ctx = await renderLaunch();
    const requests = recordLaunches(ctx);
    fireEvent.click(screen.getByTestId('multi-properties'));
    const dialog = screen.getByRole('dialog');
    fireEvent.change(within(dialog).getByLabelText('Base currency'), {
      target: {value: 'USD'},
    });
    fireEvent.click(within(dialog).getByRole('button', {name: 'OK'}));
    await selectBtc();
    fireEvent.click(screen.getByTestId('multi-run'));
    await waitFor(() => void expect(requests).toHaveLength(1));
    expect(requests[0]?.account_currency).toBe('USD');
    expect(requests[0]?.strategy_properties).toBeUndefined();
  });

  it('surfaces the running-cap refusal', async () => {
    const ctx = await renderLaunch();
    vi.spyOn(ctx.multi, 'launchMultiRun').mockRejectedValue(
      new ApiError(409, {
        code: 'CONFLICT',
        message: '2 multi-runs are already running; wait or delete one',
        trace_id: 'test',
        retryable: false,
        field_errors: [],
      })
    );
    await selectBtc();
    fireEvent.click(screen.getByTestId('multi-run'));
    await waitFor(
      () =>
        void expect(screen.getByTestId('multi-launch-error')).toHaveTextContent(
          'already running'
        )
    );
  });

  it('surfaces the empty-selection refusal', async () => {
    const ctx = await renderLaunch();
    vi.spyOn(ctx.multi, 'launchMultiRun').mockRejectedValue(
      new ApiError(422, {
        code: 'VALIDATION_FAILED',
        message:
          'a multi-run selects at least one instrument, group or watchlist',
        trace_id: 'test',
        retryable: false,
        field_errors: [],
      })
    );
    await selectBtc();
    fireEvent.click(screen.getByTestId('multi-run'));
    await waitFor(
      () =>
        void expect(screen.getByTestId('multi-launch-error')).toHaveTextContent(
          'at least one instrument'
        )
    );
  });
});
