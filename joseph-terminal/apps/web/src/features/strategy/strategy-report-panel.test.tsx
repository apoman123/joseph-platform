/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Component tests for the Strategy Report panel on the DEMO
 * sample strategy's backtest: the three TradingView tabs, the Metrics
 * tab's sections and sub-tabs, the header run controls, the Trades tab's
 * column setup, the unit toggles, the CSV exports and the Strategy
 * Properties dialog. The Metrics tab's last sections are the Monte Carlo
 * fan chart of the closed trades' permutation, the rolling windows, the
 * seasonality and the trade outcomes.
 */

import {DEMO_SAMPLE_STRATEGY_ID} from '@joseph/mock-provider';
import {render, screen, waitFor, within} from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import {afterEach, describe, expect, it, vi} from 'vitest';
import {composeFeatures} from '../../composition/features';
import {createRuntime} from '../../composition/runtime';
import {RuntimeProvider} from '../../shell/runtime-context';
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
  await screen.findByTestId('report-key-stats');
  return {ctx, controller};
}

/** DEMO configuration (no backend), mirroring the composition tests. */
const DEMO_CONFIG = {
  marketApiUrl: null,
  marketWsUrl: null,
  executionApiUrl: null,
  executionWsUrl: null,
  devToken: null,
  demo: true,
};

describe('Strategy Report panel', () => {
  it('explains an empty report', async () => {
    const ctx = createFakeContext();
    const controller = createStrategyController(ctx);
    render(<StrategyReportPanel ctx={ctx} controller={controller} />);
    expect(screen.getByText('No strategy')).toBeInTheDocument();
  });

  it('embeds the backtest analytics view on the Analytics tab', async () => {
    const runtime = createRuntime(composeFeatures, DEMO_CONFIG);
    const ctx = createFakeContext();
    const controller = createStrategyController(ctx);
    await controller.load();
    controller.select(DEMO_SAMPLE_STRATEGY_ID);
    await controller.runBacktest('mock:perp:BTCUSD', '1h');
    render(
      <RuntimeProvider runtime={runtime}>
        <StrategyReportPanel ctx={ctx} controller={controller} />
      </RuntimeProvider>
    );
    await screen.findByTestId('report-key-stats');
    const user = userEvent.setup();
    await user.click(screen.getByRole('tab', {name: 'Analytics'}));
    expect(screen.getByTestId('analytics-panel')).toBeInTheDocument();
  });

  it('shows every tab of the sample backtest', async () => {
    await renderReport();
    const user = userEvent.setup();
    expect(screen.getByText(/DEMO report/)).toBeInTheDocument();
    // The Metrics tab: key stats, the five sections and the sub-tabs.
    expect(screen.getByTestId('report-key-stats')).toBeInTheDocument();
    expect(screen.getByTestId('profit-structure')).toBeInTheDocument();
    expect(screen.getByTestId('equity-chart')).toBeInTheDocument();
    expect(screen.getByTestId('profit-histogram')).toBeInTheDocument();
    expect(screen.getByTestId('outcome-donut')).toBeInTheDocument();
    expect(screen.getByTestId('streak-tiles')).toBeInTheDocument();
    expect(screen.getByTestId('time-patterns')).toBeInTheDocument();
    expect(
      screen.queryByTestId('period-table') ??
        screen.getByTestId('period-table-empty')
    ).toBeInTheDocument();
    // The Monte Carlo fan chart section (the sample strategy trades).
    expect(screen.getByTestId('monte-carlo')).toBeInTheDocument();
    expect(screen.getByTestId('monte-carlo-tiles')).toBeInTheDocument();
    expect(screen.getByTestId('monte-carlo-svg')).toBeInTheDocument();
    // The rolling windows section (the sample run rolls both windows):
    // the chart with its metric selector.
    expect(screen.getByTestId('rolling')).toBeInTheDocument();
    expect(screen.getByTestId('rolling-svg')).toBeInTheDocument();
    await user.click(screen.getByRole('button', {name: 'Win rate'}));
    expect(screen.getByRole('button', {name: 'Win rate'})).toHaveAttribute(
      'aria-pressed',
      'true'
    );
    // The seasonality section (the sample run closes trades): the year
    // tiles, the monthly heatmap, the weekday bars and the entry grid.
    expect(screen.getByTestId('seasonality')).toBeInTheDocument();
    expect(screen.getByTestId('seasonality-years')).toBeInTheDocument();
    expect(screen.getByTestId('seasonality-months')).toBeInTheDocument();
    expect(screen.getByTestId('seasonality-weekdays')).toBeInTheDocument();
    expect(screen.getByTestId('seasonality-entry')).toBeInTheDocument();
    // The trade-outcomes section (the sample run has bars): the tiles,
    // the duration histogram, the MAE/MFE scatter and the exposure
    // chart.
    expect(screen.getByTestId('outcomes')).toBeInTheDocument();
    expect(screen.getByTestId('outcomes-tiles')).toBeInTheDocument();
    expect(screen.getByTestId('outcomes-durations')).toBeInTheDocument();
    expect(screen.getByTestId('outcomes-scatter')).toBeInTheDocument();
    expect(screen.getByTestId('outcomes-exposure')).toBeInTheDocument();
    // The benchmark comparison section (the DEMO run names no benchmark
    // symbol): the muted note.
    expect(screen.getByTestId('benchmark-empty')).toBeInTheDocument();
    await user.click(screen.getByRole('tab', {name: 'Benchmarking'}));
    expect(
      screen.getByRole('table', {name: 'Benchmarking'})
    ).toBeInTheDocument();
    await user.click(screen.getByRole('tab', {name: 'Risk-adjusted'}));
    expect(
      screen.getByRole('table', {name: 'Risk-adjusted performance'})
    ).toBeInTheDocument();
    // The Trades tab.
    await user.click(screen.getByRole('tab', {name: 'Trades'}));
    expect(
      screen.getByRole('table', {name: 'List of trades'})
    ).toBeInTheDocument();
    // The Properties tab.
    await user.click(screen.getByRole('tab', {name: 'Properties'}));
    const properties = screen.getByTestId('report-properties');
    expect(within(properties).getByText('Initial capital')).toBeInTheDocument();
    expect(within(properties).getByText('10% of equity')).toBeInTheDocument();
  });

  it('switches the metric side', async () => {
    await renderReport();
    const user = userEvent.setup();
    await user.click(
      within(screen.getByRole('group', {name: 'Metric side'})).getByRole(
        'button',
        {name: 'Long'}
      )
    );
    await user.click(screen.getByRole('tab', {name: 'Returns'}));
    const table = screen.getByRole('table', {name: 'Returns'});
    expect(within(table).getByText('Long')).toBeInTheDocument();
    expect(within(table).queryByText('All')).toBeNull();
    expect(within(table).queryByText('Short')).toBeNull();
  });

  it('sets up the Trades tab columns', async () => {
    await renderReport();
    const user = userEvent.setup();
    await user.click(screen.getByRole('tab', {name: 'Trades'}));
    const table = screen.getByRole('table', {name: 'List of trades'});
    expect(within(table).getByText('Duration')).toBeInTheDocument();
    await user.click(
      within(screen.getByTestId('column-setup')).getByText('Duration')
    );
    expect(within(table).queryByText('Duration')).toBeNull();
  });

  it('reruns with the header run controls', async () => {
    const {ctx} = await renderReport();
    const user = userEvent.setup();
    const run = vi.spyOn(ctx.clients.strategy, 'backtestStrategy');
    await user.click(screen.getByRole('checkbox', {name: 'Deep backtest'}));
    await waitFor(() => void expect(run).toHaveBeenCalled());
    expect(run.mock.calls[0]?.[1]).toMatchObject({
      strategy_properties: {use_bar_magnifier: true},
    });
  });

  it('toggles currency and percent', async () => {
    await renderReport();
    const user = userEvent.setup();
    await user.click(screen.getByRole('tab', {name: 'Returns'}));
    const row = () =>
      screen
        .getByRole('table', {name: 'Returns'})
        .querySelector('[data-metric="gross_profit"] td');
    expect(row()?.textContent).toMatch(/%/);
    await user.click(screen.getByRole('button', {name: '%'}));
    expect(row()?.textContent).not.toMatch(/%/);
    await user.click(screen.getByRole('button', {name: '%'}));
    await user.click(screen.getByRole('button', {name: 'Currency'}));
    expect(row()?.textContent).toMatch(/^[^,]*%$/);
  });

  it('sorts the trades and jumps to one', async () => {
    await renderReport();
    const user = userEvent.setup();
    await user.click(screen.getByRole('tab', {name: 'Trades'}));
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

  it('exports the trades, the metrics and the whole report', async () => {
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
    await user.click(screen.getByRole('button', {name: 'Export report XLSX'}));
    expect(click).toHaveBeenCalledTimes(3);
    const [trades, metrics, xlsx] = created;
    expect(xlsx?.type).toBe(
      'application/vnd.openxmlformats-officedocument.spreadsheetml.sheet'
    );
    const [tradesText, metricsText] = await Promise.all([
      trades?.text() ?? '',
      metrics?.text() ?? '',
    ]);
    expect(tradesText.split('\n')[0]).toMatch(/^Trade #,Type,Signal/);
    expect(metricsText.split('\n')[0]).toMatch(/^Tab,Metric,Unit/);
    // The XLSX is a ZIP: its first bytes are the local file header.
    const header = new Uint8Array(
      await (xlsx?.arrayBuffer() ?? new ArrayBuffer(4))
    ).subarray(0, 4);
    expect([...header]).toEqual([0x50, 0x4b, 0x03, 0x04]);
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
