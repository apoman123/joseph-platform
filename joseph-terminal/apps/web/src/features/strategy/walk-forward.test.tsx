/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Component tests for the walk-forward section: the panel's
 * bars, inputs, properties and fold controls become one
 * `POST /v1/backtests/walk-forward` request, the verdict band and the
 * per-fold table render from the engine's response, broken bounds and
 * engine refusals surface without a report, and DEMO mode explains that
 * the folds run on the market engine.
 */

import type {
  WalkForwardFold,
  WalkForwardRequest,
  WalkForwardResponse,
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

/** The validated strategy's id (the catalogue's first script). */
const SCRIPT = 'builtin:ema-trend-long';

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
 * Builds one fold result.
 * @param foldNumber 1-based fold number.
 * @param overrides Fields to replace.
 * @return The fold result.
 */
function fold(
  foldNumber: number,
  overrides: Partial<WalkForwardFold> = {}
): WalkForwardFold {
  return {
    fold: foldNumber,
    train_from_ms: 1_798_000_000_000 + foldNumber * 1_000_000,
    train_to_ms: 1_799_000_000_000 + foldNumber * 1_000_000,
    train_candles: 116,
    train_return_pct: 3.5,
    train_trades: 4,
    train_sharpe: 1.2,
    test_from_ms: 1_799_000_000_000 + foldNumber * 1_000_000,
    test_to_ms: 1_799_500_000_000 + foldNumber * 1_000_000,
    test_candles: 50,
    test_return_pct: 1.2,
    test_trades: 2,
    test_sharpe: 0.9,
    fold_robustness_score: 0.85,
    insufficient_data: false,
    ...overrides,
  };
}

/**
 * Builds a walk-forward response: three folds, the last one without a
 * warmup, and the ROBUST band.
 * @param overrides Fields to replace.
 * @return The response.
 */
function walkForwardResult(
  overrides: Partial<WalkForwardResponse> = {}
): WalkForwardResponse {
  return {
    instrument_id: 'mock:perp:BTCUSD',
    script_id: SCRIPT,
    timeframe: '5m',
    total_candles: 500,
    n_splits: 3,
    train_ratio: 0.7,
    from_ms: 1_798_000_000_000,
    to_ms: 1_800_000_000_000,
    avg_train_return_pct: 4.2,
    avg_test_return_pct: 1.1,
    robustness_score: 0.85,
    scored_folds: 2,
    insufficient_data_folds: 1,
    verdict:
      'ROBUST -- strategy performs consistently in-sample and out-of-sample',
    caveat:
      'No parameters are optimised on the train window (fixed defaults run on both slices), so this score measures regime consistency across windows, not parameter overfitting in the classical sense.',
    oos_total_trades: 12,
    oos_win_rate_pct: 58.3,
    oos_sharpe_ratio: 1.4,
    oos_max_drawdown_pct: -3.2,
    oos_total_return_pct: 2.4,
    buy_and_hold_return_pct: 5.1,
    initial_capital: 10_000,
    commission_pct: 0,
    slippage_pct: 0,
    folds: [
      fold(1),
      fold(2),
      fold(3, {
        fold_robustness_score: null,
        insufficient_data: true,
      }),
    ],
    ...overrides,
  };
}

describe('walk-forward validation', () => {
  it('runs the panel run as one validation and reports the folds', async () => {
    const {ctx} = await renderPanel();
    const walkForward = vi
      .spyOn(ctx.clients.strategy, 'walkForward')
      .mockResolvedValue(walkForwardResult());
    const user = userEvent.setup();
    await user.click(screen.getByRole('tab', {name: 'Backtest'}));
    await user.click(screen.getByRole('button', {name: 'Run walk-forward'}));
    await waitFor(() => void expect(walkForward).toHaveBeenCalledTimes(1));
    const request = walkForward.mock.calls[0]?.[0] as WalkForwardRequest;
    expect(request).toMatchObject({
      instrument_id: 'mock:perp:BTCUSD',
      timeframe: '5m',
      limit: 500,
      script_id: SCRIPT,
      n_splits: 3,
      train_ratio: 0.7,
      settings: {
        initial_capital: 10_000,
        commission_pct: 0,
        slippage_pct: 0,
      },
    });
    expect(request.inputs).toBeDefined();

    const report = await screen.findByTestId('walk-forward-report');
    expect(within(report).getByText('ROBUST')).toBeTruthy();
    // The verdict score plus the two scored folds' scores.
    expect(within(report).getAllByText('0.85')).toHaveLength(3);
    expect(within(report).getByText('+5.10%')).toBeTruthy();
    const table = within(report).getByRole('table');
    expect(within(table).getAllByRole('row')).toHaveLength(4);
    // The fold without a warmup shows no score.
    const last = within(table).getByTestId('walk-forward-fold-3');
    expect(within(last).getByText('—')).toBeTruthy();
    expect(
      within(report).getByText(/1 of 3 folds could not warm up/)
    ).toBeTruthy();
    expect(within(report).getByText(/regime consistency/)).toBeTruthy();
  });

  it('sends the edited fold count, train share and properties', async () => {
    const {ctx} = await renderPanel();
    const walkForward = vi
      .spyOn(ctx.clients.strategy, 'walkForward')
      .mockResolvedValue(
        walkForwardResult({
          n_splits: 4,
          train_ratio: 0.8,
          robustness_score: 0.3,
          verdict:
            'WEAK -- significant out-of-sample degradation, likely overfitted',
        })
      );
    const user = userEvent.setup();
    await user.click(screen.getByRole('tab', {name: 'Backtest'}));
    await user.clear(screen.getByLabelText('Walk-forward folds'));
    await user.type(screen.getByLabelText('Walk-forward folds'), '4');
    await user.clear(screen.getByLabelText('Walk-forward train share'));
    await user.type(screen.getByLabelText('Walk-forward train share'), '0.8');
    await user.type(screen.getByLabelText('Commission (bps per fill)'), '10');
    await user.click(screen.getByRole('button', {name: 'Run walk-forward'}));
    await waitFor(() => void expect(walkForward).toHaveBeenCalledTimes(1));
    const request = walkForward.mock.calls[0]?.[0] as WalkForwardRequest;
    expect(request).toMatchObject({
      n_splits: 4,
      train_ratio: 0.8,
      settings: {commission_pct: 0.1},
    });
    const report = await screen.findByTestId('walk-forward-report');
    expect(within(report).getByText('WEAK')).toBeTruthy();
  });

  it('refuses broken bounds before asking the engine', async () => {
    const {ctx} = await renderPanel();
    const walkForward = vi
      .spyOn(ctx.clients.strategy, 'walkForward')
      .mockResolvedValue(walkForwardResult());
    const user = userEvent.setup();
    await user.click(screen.getByRole('tab', {name: 'Backtest'}));
    await user.clear(screen.getByLabelText('Walk-forward folds'));
    await user.type(screen.getByLabelText('Walk-forward folds'), '1');
    await user.click(screen.getByRole('button', {name: 'Run walk-forward'}));
    expect(
      await screen.findByText(/Folds must be a whole number between 2 and 10/)
    ).toBeTruthy();
    await user.clear(screen.getByLabelText('Walk-forward folds'));
    await user.type(screen.getByLabelText('Walk-forward folds'), '3');
    await user.clear(screen.getByLabelText('Walk-forward train share'));
    await user.type(screen.getByLabelText('Walk-forward train share'), '0.95');
    await user.click(screen.getByRole('button', {name: 'Run walk-forward'}));
    expect(
      await screen.findByText(/train share must be between 0.5 and 0.9/)
    ).toBeTruthy();
    expect(walkForward).not.toHaveBeenCalled();
  });

  it('shows an engine refusal without a report', async () => {
    const {ctx} = await renderPanel();
    vi.spyOn(ctx.clients.strategy, 'walkForward').mockRejectedValue(
      new Error('not enough data (50 bars) for 10 splits; try a longer period')
    );
    const user = userEvent.setup();
    await user.click(screen.getByRole('tab', {name: 'Backtest'}));
    await user.click(screen.getByRole('button', {name: 'Run walk-forward'}));
    expect(
      await screen.findByText(/not enough data \(50 bars\) for 10 splits/)
    ).toBeTruthy();
    expect(screen.queryByTestId('walk-forward-report')).toBeNull();
  });

  it('explains in DEMO that the folds run on the market engine', async () => {
    await renderPanel();
    const user = userEvent.setup();
    await user.click(screen.getByRole('tab', {name: 'Backtest'}));
    await user.click(screen.getByRole('button', {name: 'Run walk-forward'}));
    expect(
      await screen.findByText(
        /Walk-forward validation of builtin:ema-trend-long runs on the market engine/
      )
    ).toBeTruthy();
  });
});
