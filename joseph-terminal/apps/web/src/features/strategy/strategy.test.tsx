/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Component tests for the Python strategy panel against the
 * DEMO strategy client.
 */

import {screen, waitFor, within} from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import {afterEach, describe, expect, it, vi} from 'vitest';
import type {StrategyScript} from '@joseph/contracts';
import {
  createFakeContext,
  renderFeature,
  type RenderedFeature,
} from '../trading/testing/fake-context';
import {STRATEGY_FEATURE} from './index';
import {AUTO_LIVE_LOCK_REASON} from './strategy-panel';
import {boundProperties, defaultInputs, runRefusal} from './strategy-store';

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
 * Renders the panel over a listing with one owned Rust strategy, the
 * way the engine reports a tenant Rust version.
 * @param rustEnabled Whether the engine reports the sandbox enabled.
 * @return Promise that never rejects.
 */
async function renderOwnedRust(rustEnabled: boolean): Promise<void> {
  const momentum: StrategyScript = {
    script_id: 'my-momentum',
    origin: 'tenant',
    title: 'Momentum',
    description: '',
    version: 1,
    language: 'rust',
    inputs: {},
    source_available: true,
    enabled: true,
  };
  const ctx = createFakeContext({clients: {demo: false}});
  vi.spyOn(ctx.clients.strategy, 'listStrategyScripts').mockResolvedValue({
    scripts: [momentum],
    runtime_enabled: false,
    rust_enabled: rustEnabled,
  });
  rendered = await renderFeature(
    STRATEGY_FEATURE,
    'side-panel',
    undefined,
    ctx
  );
  await screen.findByRole('option', {name: /Momentum/});
}

describe('strategy panel', () => {
  it('lists built-in strategies and edits their declared inputs', async () => {
    await renderPanel();
    const user = userEvent.setup();
    const picker = screen.getByRole('combobox', {name: 'Strategy script'});
    expect(within(picker).getByRole('group', {name: 'Built-in'})).toBeTruthy();
    const length = screen.getByRole('spinbutton', {name: 'EMA length'});
    expect(length).toHaveValue(20);
    await user.clear(length);
    await user.type(length, '34');
    expect(screen.getByRole('spinbutton', {name: 'EMA length'})).toHaveValue(
      34
    );
    await user.selectOptions(picker, 'builtin:rsi-reversion-short');
    expect(
      screen.getByRole('spinbutton', {name: 'RSI crosses below'})
    ).toHaveValue(70);
    await user.click(screen.getByRole('button', {name: 'Reset to defaults'}));
  });

  it('runs a labelled DEMO backtest with metrics and trades', async () => {
    await renderPanel();
    const user = userEvent.setup();
    await user.click(screen.getByRole('tab', {name: 'Backtest'}));
    await user.click(screen.getByRole('button', {name: 'Run backtest'}));
    const report = await screen.findByTestId('backtest-report');
    expect(within(report).getByText(/Demo report/)).toBeInTheDocument();
    expect(within(report).getByText('Win rate')).toBeInTheDocument();
    const trades = within(report).getByRole('table', {name: 'Backtest trades'});
    expect(within(trades).getAllByRole('row').length).toBeGreaterThan(1);
  });

  it('backtests with the edited capital, commission and slippage', async () => {
    const {ctx} = await renderPanel();
    const run = vi.spyOn(ctx.clients.strategy, 'backtestStrategy');
    const user = userEvent.setup();
    await user.click(screen.getByRole('tab', {name: 'Backtest'}));
    const capital = screen.getByRole('spinbutton', {name: 'Initial capital'});
    expect(capital).toHaveValue(10_000);
    await user.clear(capital);
    await user.type(capital, '25000');
    const commission = screen.getByRole('spinbutton', {
      name: 'Commission (bps per fill)',
    });
    await user.clear(commission);
    await user.type(commission, '4.5');
    const slippage = screen.getByRole('spinbutton', {
      name: 'Slippage (bps per fill)',
    });
    await user.clear(slippage);
    await user.type(slippage, '2');
    await user.click(screen.getByRole('button', {name: 'Run backtest'}));
    await screen.findByTestId('backtest-report');
    expect(run).toHaveBeenCalledWith(
      'builtin:ema-trend-long',
      expect.objectContaining({
        initial_equity: 25_000,
        commission_bps: 4.5,
        slippage_bps: 2,
      })
    );
  });

  it('bounds backtest properties to the engine ranges', () => {
    expect(
      boundProperties({
        initialEquity: -5,
        commissionBps: 5000,
        slippageBps: Number.NaN,
      })
    ).toEqual({initialEquity: 10_000, commissionBps: 1000, slippageBps: 0});
  });

  it('activates, pauses and deletes with AUTO_LIVE locked', async () => {
    const {ctx} = await renderPanel();
    const user = userEvent.setup();
    await user.click(screen.getByRole('tab', {name: 'Activate'}));
    const mode = screen.getByRole('combobox', {name: 'Activation mode'});
    expect(
      within(mode).getByRole('option', {name: 'Automatic live (locked)'})
    ).toBeDisabled();
    expect(screen.getByTestId('auto-live-lock')).toHaveTextContent(
      AUTO_LIVE_LOCK_REASON
    );
    await user.selectOptions(mode, 'PAPER');
    await user.click(screen.getByRole('button', {name: 'Activate'}));
    const list = await screen.findByRole('list', {name: 'Activations'});
    expect(within(list).getByText('active')).toBeInTheDocument();
    expect(
      within(list).getByText('builtin:ema-trend-long:vdemo')
    ).toBeInTheDocument();
    await user.click(within(list).getByRole('button', {name: 'Pause'}));
    await within(list).findByText('paused');
    await user.click(within(list).getByRole('button', {name: 'Delete'}));
    await screen.findByText('No activations');
    await expect(
      ctx.strategy.createActivation({
        script_id: 'builtin:ema-trend-long',
        instrument_ids: ['mock:perp:BTCUSD'],
        tf: '5m',
        mode: 'AUTO_LIVE',
      })
    ).rejects.toMatchObject({body: {code: 'TRADE_MODE_DISABLED'}});
  });

  it('shows recent signals and copies a built-in to owned scripts', async () => {
    await renderPanel();
    const user = userEvent.setup();
    await user.selectOptions(
      screen.getByRole('combobox', {name: 'Strategy script'}),
      'builtin:pivot-bounce-long'
    );
    await user.click(screen.getByRole('tab', {name: 'Signals'}));
    const signals = await screen.findByRole('list', {name: 'Strategy signals'});
    expect(within(signals).getAllByRole('listitem')).toHaveLength(1);
    await user.click(screen.getByRole('tab', {name: 'Source'}));
    await user.click(screen.getByRole('button', {name: 'Open source'}));
    expect(await screen.findByLabelText('Strategy source')).toHaveTextContent(
      '# DEMO'
    );
    await user.click(screen.getByRole('button', {name: 'Copy to my scripts'}));
    await waitFor(() => {
      expect(
        within(
          screen.getByRole('combobox', {name: 'Strategy script'})
        ).getByRole('group', {name: 'My scripts'})
      ).toBeTruthy();
    });
  });

  it('reads input defaults from declarations', () => {
    expect(defaultInputs(undefined)).toEqual({});
  });

  it('refuses owned strategies in DEMO and gates them by language', async () => {
    await renderPanel();
    const user = userEvent.setup();
    await user.selectOptions(
      screen.getByRole('combobox', {name: 'Strategy script'}),
      'builtin:pivot-bounce-long'
    );
    await user.click(screen.getByRole('tab', {name: 'Source'}));
    await user.click(screen.getByRole('button', {name: 'Copy to my scripts'}));
    const picker = await screen.findByRole('combobox', {
      name: 'Strategy script',
    });
    await waitFor(() => {
      expect(within(picker).getByRole('option', {name: /copy/})).toBeTruthy();
    });
    await user.selectOptions(picker, 'my-strategy');
    // DEMO has no runtime: the owned copy cannot run here.
    expect(screen.getByTestId('run-refusal')).toHaveTextContent(
      /market engine/
    );
    await user.click(screen.getByRole('tab', {name: 'Backtest'}));
    expect(screen.getByRole('button', {name: 'Run backtest'})).toBeDisabled();
  });

  it('refuses an owned Rust strategy without the build sandbox', async () => {
    const user = userEvent.setup();
    await renderOwnedRust(false);
    await user.click(screen.getByRole('tab', {name: 'Backtest'}));
    expect(screen.getByTestId('run-refusal')).toHaveTextContent(
      /JOSEPH_SCRIPT_RUST_DIR/
    );
    expect(screen.getByRole('button', {name: 'Run backtest'})).toBeDisabled();
  });

  it('runs an owned Rust strategy with the build sandbox enabled', async () => {
    const user = userEvent.setup();
    await renderOwnedRust(true);
    await user.click(screen.getByRole('tab', {name: 'Backtest'}));
    expect(screen.queryByTestId('run-refusal')).toBeNull();
    expect(screen.getByRole('button', {name: 'Run backtest'})).toBeEnabled();
  });
});

describe('runRefusal', () => {
  /**
   * Builds an owned strategy of `language`, left undefined when the
   * provider does not report it.
   * @param language Declared language, or undefined.
   * @return Owned strategy summary.
   */
  function owned(language?: StrategyScript['language']): StrategyScript {
    return {
      script_id: 'my-strategy',
      origin: 'tenant',
      title: 'Mine',
      description: '',
      version: 1,
      language,
      inputs: {},
      source_available: true,
      enabled: true,
    };
  }

  it('lets catalog strategies run everywhere', () => {
    const builtin = {...owned(), origin: 'builtin' as const};
    expect(runRefusal(builtin, false, false, true)).toBeNull();
    expect(runRefusal(undefined, false, false, false)).toBeNull();
  });

  it('gates owned Rust on the build sandbox, not the Docker runtime', () => {
    expect(runRefusal(owned('rust'), false, false, false)).toMatch(
      /JOSEPH_SCRIPT_RUST_DIR/
    );
    expect(runRefusal(owned('rust'), true, true, false)).toBeNull();
  });

  it('gates owned Python on the Docker runtime', () => {
    expect(runRefusal(owned('python'), false, true, false)).toMatch(
      /JOSEPH_SCRIPT_RUNTIME=docker/
    );
    expect(runRefusal(owned('python'), true, false, false)).toBeNull();
    // A version without a declared language is Python, the schema default.
    expect(runRefusal(owned(), true, false, false)).toBeNull();
  });

  it('runs owned Pine in the Market service without a runtime', () => {
    expect(runRefusal(owned('pine'), false, false, false)).toBeNull();
  });

  it('refuses every owned strategy in DEMO', () => {
    for (const language of ['rust', 'pine', 'python', undefined] as const) {
      expect(runRefusal(owned(language), true, true, true)).toMatch(
        /market engine/
      );
    }
  });
});
