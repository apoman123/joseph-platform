/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Component tests for the Strategy Report panel on the DEMO
 * sample strategy's backtest: every tab, the unit toggles, the List of
 * trades, the CSV exports and the Strategy Properties dialog.
 */

import {DEMO_SAMPLE_STRATEGY_ID} from '@joseph/mock-provider';
import {render, screen, waitFor, within} from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import {afterEach, describe, expect, it, vi} from 'vitest';
import {createFakeContext} from '../trading/testing/fake-context';
import {StrategyReportPanel} from './strategy-report-panel';
import {createStrategyController} from './strategy-store';

afterEach(() => {
  vi.restoreAllMocks();
});

/**
 * Renders the report after a DEMO backtest of the sample strategy.
 * @return The fake context and controller.
 */
async function renderReport() {
  const ctx = createFakeContext();
  const controller = createStrategyController(ctx);
  await controller.load();
  controller.select(DEMO_SAMPLE_STRATEGY_ID);
  await controller.runBacktest('mock:perp:BTCUSD', '1h');
  render(<StrategyReportPanel ctx={ctx} controller={controller} />);
  await screen.findByTestId('report-overview');
  return {ctx, controller};
}

describe('Strategy Report panel', () => {
  it('explains an empty report', async () => {
    const ctx = createFakeContext();
    const controller = createStrategyController(ctx);
    render(<StrategyReportPanel ctx={ctx} controller={controller} />);
    expect(screen.getByText('No strategy')).toBeInTheDocument();
  });

  it('shows every tab of the sample backtest', async () => {
    await renderReport();
    const user = userEvent.setup();
    expect(screen.getByText(/DEMO report/)).toBeInTheDocument();
    expect(screen.getByText('Total P&L')).toBeInTheDocument();
    expect(screen.getByTestId('equity-chart')).toBeInTheDocument();
    await user.click(screen.getByRole('tab', {name: 'Performance'}));
    const performance = screen.getByRole('table', {name: 'Performance'});
    expect(within(performance).getByText('Net profit')).toBeInTheDocument();
    expect(within(performance).getByText('Long')).toBeInTheDocument();
    await user.click(screen.getByRole('tab', {name: 'Trades analysis'}));
    expect(screen.getByText('Percent profitable')).toBeInTheDocument();
    await user.click(
      screen.getByRole('tab', {name: 'Risk/performance ratios'})
    );
    expect(screen.getByText('Sharpe ratio')).toBeInTheDocument();
    expect(screen.getByText('Margin calls')).toBeInTheDocument();
    await user.click(screen.getByRole('tab', {name: 'Properties'}));
    const properties = screen.getByTestId('report-properties');
    expect(within(properties).getByText('Initial capital')).toBeInTheDocument();
    expect(within(properties).getByText('10% of equity')).toBeInTheDocument();
  });

  it('toggles currency and percent', async () => {
    await renderReport();
    const user = userEvent.setup();
    await user.click(screen.getByRole('tab', {name: 'Performance'}));
    const row = () =>
      screen
        .getByRole('table', {name: 'Performance'})
        .querySelector('[data-metric="gross_profit"] td');
    expect(row()?.textContent).toMatch(/%/);
    await user.click(screen.getByRole('button', {name: '%'}));
    expect(row()?.textContent).not.toMatch(/%/);
    await user.click(screen.getByRole('button', {name: '%'}));
    await user.click(screen.getByRole('button', {name: 'Currency'}));
    expect(row()?.textContent).toMatch(/^[^,]*%$/);
  });

  it('sorts the List of trades and jumps to a trade', async () => {
    await renderReport();
    const user = userEvent.setup();
    await user.click(screen.getByRole('tab', {name: 'List of trades'}));
    const table = screen.getByRole('table', {name: 'List of trades'});
    const numbers = () =>
      within(table)
        .getAllByRole('button', {name: /entry on the chart$/})
        .map(button => Number(button.textContent));
    const descending = numbers();
    expect(descending[0]).toBeGreaterThan(descending.at(-1) ?? 0);
    await user.click(within(table).getByRole('button', {name: 'Trade #'}));
    const ascending = numbers();
    expect(ascending[0]).toBe(1);
    await user.click(
      within(table).getByRole('button', {
        name: 'Show trade 1 entry on the chart',
      })
    );
    expect(screen.getByTestId('report-status')).toHaveTextContent(
      /Showing the bar of .* on the chart/
    );
  });

  it('exports the trades and the metrics as CSV', async () => {
    await renderReport();
    const user = userEvent.setup();
    const created: Blob[] = [];
    vi.spyOn(URL, 'createObjectURL').mockImplementation(blob => {
      created.push(blob as Blob);
      return 'blob:report';
    });
    vi.spyOn(URL, 'revokeObjectURL').mockImplementation(() => undefined);
    const click = vi
      .spyOn(HTMLAnchorElement.prototype, 'click')
      .mockImplementation(() => undefined);
    await user.click(screen.getByRole('button', {name: 'Export trades CSV'}));
    await user.click(screen.getByRole('button', {name: 'Export metrics CSV'}));
    expect(click).toHaveBeenCalledTimes(2);
    const [trades, metrics] = await Promise.all(created.map(b => b.text()));
    expect(trades?.split('\n')[0]).toMatch(/^Trade #,Type,Signal/);
    expect(metrics?.split('\n')[0]).toMatch(/^Tab,Metric,Unit/);
  });

  it('reruns the backtest with changed Strategy Properties', async () => {
    const {ctx, controller} = await renderReport();
    const user = userEvent.setup();
    const run = vi.spyOn(ctx.clients.strategy, 'backtestStrategy');
    await user.click(screen.getByRole('button', {name: /Strategy properties/}));
    const dialog = screen.getByRole('dialog');
    const capital = within(dialog).getByRole('spinbutton', {
      name: 'Initial capital',
    });
    expect(capital).toHaveValue(10_000);
    await user.clear(capital);
    await user.type(capital, '5000');
    await user.selectOptions(
      within(dialog).getByRole('combobox', {name: 'Commission type'}),
      'cash_per_order'
    );
    await user.click(within(dialog).getByLabelText('Quantity'));
    await user.click(within(dialog).getByRole('button', {name: 'OK'}));
    await waitFor(() => void expect(run).toHaveBeenCalled());
    expect(run.mock.calls[0]?.[1]).toMatchObject({
      strategy_properties: {
        initial_capital: 5000,
        commission_type: 'cash_per_order',
      },
    });
    const saved =
      controller.state.get().strategySettings[DEMO_SAMPLE_STRATEGY_ID];
    expect(saved?.marks.quantities).toBe(false);
    expect(ctx.settings.read({})).toMatchObject({
      strategies: {
        [DEMO_SAMPLE_STRATEGY_ID]: {properties: {initial_capital: 5000}},
      },
    });
    await user.click(screen.getByRole('tab', {name: 'Properties'}));
    await waitFor(
      () =>
        void expect(screen.getByTestId('report-properties')).toHaveTextContent(
          '5,000.00'
        )
    );
  });

  it('refuses invalid properties', async () => {
    await renderReport();
    const user = userEvent.setup();
    await user.click(screen.getByRole('button', {name: /Strategy properties/}));
    const dialog = screen.getByRole('dialog');
    await user.clear(
      within(dialog).getByRole('spinbutton', {name: 'Initial capital'})
    );
    expect(within(dialog).getByRole('alert')).toHaveTextContent(
      'Initial capital must be above zero.'
    );
    expect(within(dialog).getByRole('button', {name: 'OK'})).toBeDisabled();
    await user.click(within(dialog).getByRole('button', {name: 'Cancel'}));
    expect(screen.queryByRole('dialog')).toBeNull();
  });
});
