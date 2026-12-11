/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Tests for the screener: column ids, sorting, formatting,
 * the Pine Screener columns, the preset migration, the virtual table and
 * the panel on the DEMO screener (columns, filters, sorting, hidden
 * columns, retry, the Pine Screener and saved setups).
 */

import type {ScreenRow} from '@joseph/contracts';
import {
  DEMO_PINE_SCREENER_ID,
  DEMO_PINE_SCREENER_OUTPUTS,
  DemoMarketDataClient,
  DemoScreenerClient,
  DemoStudyClient,
  DemoWatchlistsClient,
} from '@joseph/mock-provider';
import {fireEvent, screen, waitFor, within} from '@testing-library/react';
import {afterEach, describe, expect, it} from 'vitest';
import {
  createFakeContext,
  renderFeature,
  type RenderedFeature,
} from '../trading/testing/fake-context';
import {SCREENER_FEATURE} from './index';
import {ROW_HEIGHT, visibleRange} from './results-table';
import {
  columnIdFor,
  formatCell,
  migratePresets,
  pineColumns,
  sortRows,
} from './screen-model';

let rendered: RenderedFeature | null = null;

afterEach(() => {
  rendered?.dispose();
  rendered = null;
});

/**
 * Renders the panel over a DEMO screener with real DEMO candles.
 * @param watchlists DEMO watchlists to use.
 * @return The rendered feature.
 */
async function renderPanel(
  watchlists = new DemoWatchlistsClient()
): Promise<RenderedFeature> {
  const market = new DemoMarketDataClient();
  const studies = new DemoStudyClient(market);
  const screener = new DemoScreenerClient({market, studies, watchlists});
  const ctx = createFakeContext({clients: {screener, watchlists, studies}});
  return renderFeature(SCREENER_FEATURE, 'side-panel', undefined, ctx);
}

/**
 * Waits until the screen finished.
 * @return Resolves once the progress line says complete.
 */
async function finished(): Promise<void> {
  await waitFor(
    () =>
      void expect(screen.getByTestId('screener-progress')).toHaveTextContent(
        'complete'
      ),
    {timeout: 8000}
  );
}

describe('screen model', () => {
  it('builds unique column ids', () => {
    const taken = new Set(['rsi']);
    expect(columnIdFor('builtin:rsi', taken)).toBe('rsi_2');
    expect(columnIdFor('Relative Strength Index', new Set())).toBe(
      'relative_strength_index'
    );
    expect(columnIdFor('50 day', new Set())).toBe('c_50_day');
    expect(columnIdFor('Price', new Set())).toBe('price_2');
  });

  it('sorts rows with missing values last', () => {
    const rows: ScreenRow[] = [
      {instrument_id: 'a', values: {perf_1m: 2}},
      {instrument_id: 'b', values: {perf_1m: null}},
      {instrument_id: 'c', values: {perf_1m: 5}},
    ];
    expect(sortRows(rows, 'perf_1m', true).map(r => r.instrument_id)).toEqual([
      'c',
      'a',
      'b',
    ]);
    expect(sortRows(rows, 'perf_1m', false).map(r => r.instrument_id)).toEqual([
      'a',
      'c',
      'b',
    ]);
    expect(sortRows(rows, null, true).map(r => r.instrument_id)).toEqual([
      'a',
      'b',
      'c',
    ]);
  });

  it('formats cells by column', () => {
    expect(formatCell('perf_1m', 1.234)).toBe('+1.23%');
    expect(formatCell('change', -2)).toBe('-2');
    expect(formatCell('volume', 1_500_000)).toBe('1.5M');
    expect(formatCell('rsi', null)).toBe('—');
  });

  it('turns Pine Screener plots and conditions into columns', () => {
    const columns = pineColumns(DEMO_PINE_SCREENER_OUTPUTS, '1h', {length: 7});
    expect(columns.map(c => [c.column_id, c.plot, c.alertcondition])).toEqual([
      ['rsi', 'RSI', undefined],
      ['rsi_ma', 'RSI MA', undefined],
      ['rsi_crosses_above_50', undefined, 'RSI crosses above 50'],
    ]);
    expect(columns.every(c => c.tf === '1h' && c.inputs?.length === 7)).toBe(
      true
    );
  });

  it('moves the earlier filter presets to setups', () => {
    const [setup, ...rest] = migratePresets([
      {
        name: 'Liquid',
        venue: 'binance',
        marketType: 'perp',
        tf: '1h',
        conditions: [{script_id: 'builtin:liquidity-qualification'}],
        maxSymbols: 300,
      },
      {name: 'All venues', venue: '', conditions: []},
    ]);
    expect(rest).toEqual([]);
    expect(setup?.screen.universe).toEqual({
      kind: 'venue',
      venue: 'binance',
      market_type: 'perp',
      query: '',
    });
    expect(setup?.screen.filters).toEqual([
      {column: 'liquidity_qualification', op: 'equal', value: 1},
    ]);
    expect(setup?.screen.max_symbols).toBe(300);
  });

  it('draws only the rows in view', () => {
    const [first, end] = visibleRange(10_000, 5000 * ROW_HEIGHT, 280);
    expect(first).toBe(4992);
    expect(end - first).toBeLessThan(40);
    expect(visibleRange(3, 0, 0)).toEqual([0, 3]);
  });
});

describe('screener panel', () => {
  it('screens the DEMO venue and opens a row on the chart', async () => {
    rendered = await renderPanel();
    fireEvent.click(await screen.findByTestId('screener-run'));
    await finished();
    const row = await screen.findByTestId('screener-row-mock:perp:ETHUSD');
    fireEvent.click(row);
    expect(rendered.ctx.selection.get().instrumentId).toBe('mock:perp:ETHUSD');
    const table = screen.getByRole('table', {name: 'Screener results'});
    expect(within(table).getByText('Perf 1M')).toBeInTheDocument();
  });

  it('adds a column from the picker, filters, sorts and hides columns', async () => {
    rendered = await renderPanel();
    fireEvent.click(await screen.findByTestId('screener-add-column'));
    fireEvent.change(screen.getByTestId('screener-column-search'), {
      target: {value: 'relative strength'},
    });
    fireEvent.click(await screen.findByTestId('screener-source-builtin:rsi'));
    expect(
      screen.getByTestId('screener-column-relative_strength_index')
    ).toBeInTheDocument();
    fireEvent.click(screen.getByTestId('screener-add-filter'));
    fireEvent.change(screen.getByLabelText('Filter 1 column'), {
      target: {value: 'price'},
    });
    fireEvent.change(screen.getByLabelText('Filter 1 value'), {
      target: {value: '1000'},
    });
    fireEvent.click(screen.getByTestId('screener-run'));
    await finished();
    await screen.findByTestId('screener-row-mock:perp:BTCUSD');
    expect(
      screen.queryByTestId('screener-row-mock:perp:SOLUSD')
    ).not.toBeInTheDocument();
    fireEvent.click(screen.getByTestId('screener-sort-price'));
    const header = screen.getByTestId('screener-sort-price').closest('th');
    expect(header).toHaveAttribute('aria-sort', 'descending');
    const ids = screen
      .getAllByTestId(/^screener-row-/)
      .map(row => row.getAttribute('data-testid'));
    expect(ids[0]).toBe('screener-row-mock:perp:BTCUSD');
    fireEvent.click(screen.getByTestId('screener-show-volume'));
    expect(
      screen.queryByTestId('screener-sort-volume')
    ).not.toBeInTheDocument();
  });

  it('builds a Pine Screener from a saved Pine indicator', async () => {
    rendered = await renderPanel();
    fireEvent.click(await screen.findByTestId('screener-mode-pine'));
    const select = screen.getByTestId('screener-pine-script');
    await waitFor(
      () =>
        void expect(
          within(select).getByRole('option', {name: 'RSI screen'})
        ).toBeInTheDocument()
    );
    fireEvent.change(select, {target: {value: DEMO_PINE_SCREENER_ID}});
    await waitFor(
      () =>
        void expect(
          screen.getByTestId('screener-pine-columns')
        ).toHaveTextContent('RSI, RSI MA, RSI crosses above 50')
    );
    fireEvent.click(screen.getByTestId('screener-run'));
    await finished();
    expect(screen.getByTestId('screener-sort-rsi_ma')).toHaveTextContent(
      'RSI MA'
    );
  });

  it('retries the instruments a screen could not evaluate', async () => {
    const watchlists = new DemoWatchlistsClient();
    await watchlists.create({
      name: 'Mixed',
      sections: [{instrument_ids: ['mock:perp:ETHUSD', 'binance:perp:XUSDT']}],
    });
    rendered = await renderPanel(watchlists);
    fireEvent.change(await screen.findByLabelText('Universe'), {
      target: {value: 'watchlist'},
    });
    await waitFor(
      () =>
        void expect(screen.getByLabelText('Watchlist')).toHaveDisplayValue(
          'Mixed'
        )
    );
    fireEvent.click(screen.getByTestId('screener-run'));
    await finished();
    expect(screen.getByText('binance:perp:XUSDT')).toBeInTheDocument();
    fireEvent.click(screen.getByTestId('screener-retry'));
    await waitFor(
      () =>
        void expect(screen.getByTestId('screener-progress')).toHaveTextContent(
          'running · 1/2 scanned'
        )
    );
    await waitFor(
      () =>
        void expect(screen.getByTestId('screener-progress')).toHaveTextContent(
          /complete · 2\/2 scanned/
        ),
      {timeout: 8000}
    );
    expect(screen.getByTestId('screener-retry')).toHaveTextContent(
      'Retry failed (1)'
    );
  });

  it('saves a screen and loads it again', async () => {
    rendered = await renderPanel();
    fireEvent.change(await screen.findByLabelText('Max symbols'), {
      target: {value: '2'},
    });
    fireEvent.change(screen.getByTestId('screener-setup-name'), {
      target: {value: 'Two symbols'},
    });
    fireEvent.click(screen.getByTestId('screener-setup-save-as'));
    await screen.findByText('Saved “Two symbols”');
    fireEvent.change(screen.getByLabelText('Max symbols'), {
      target: {value: '9'},
    });
    const saved = screen.getByTestId('screener-setup');
    const option = within(saved).getByRole('option', {name: 'Two symbols'});
    fireEvent.change(saved, {target: {value: option.getAttribute('value')}});
    expect(screen.getByLabelText('Max symbols')).toHaveValue(2);
  });
});
