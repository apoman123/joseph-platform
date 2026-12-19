/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Component tests for the multi-backtest instrument
 * picker: the debounced cross-venue search with its venue filter and
 * failure message, the market-group tabs, the preset and user-group
 * chips resolving into the selection with their timestamp, the top-N cap
 * control, the watchlist import (de-duplicated, with its list failure and
 * retry) and the selection list.
 */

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
async function renderPicker(): Promise<FakeContext> {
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
 * Types into the search box and waits for the debounced results.
 * @param text Search text.
 * @return Resolves once the rows settled.
 */
async function search(text: string): Promise<void> {
  fireEvent.change(screen.getByLabelText('Search instruments'), {
    target: {value: text},
  });
}

describe('InstrumentPicker', () => {
  it('searches, multi-selects, removes and clears', async () => {
    await renderPicker();
    await search('BTC');
    await waitFor(
      () =>
        void expect(
          screen.getByTestId('picker-result-mock:perp:BTCUSD')
        ).toBeInTheDocument()
    );
    expect(
      screen.queryByTestId('picker-result-mock:perp:ETHUSD')
    ).not.toBeInTheDocument();
    fireEvent.click(screen.getByTestId('picker-check-mock:perp:BTCUSD'));
    expect(screen.getByTestId('picker-selection-count')).toHaveTextContent('1');
    // Every USD perpetual matches, so the selection can grow to two.
    await search('USD');
    await waitFor(
      () =>
        void expect(
          screen.getByTestId('picker-result-mock:perp:ETHUSD')
        ).toBeInTheDocument()
    );
    fireEvent.click(screen.getByTestId('picker-check-mock:perp:ETHUSD'));
    expect(screen.getByTestId('picker-selection-count')).toHaveTextContent('2');
    fireEvent.click(screen.getByTestId('selection-remove-mock:perp:BTCUSD'));
    expect(screen.getByTestId('picker-selection-count')).toHaveTextContent('1');
    fireEvent.click(screen.getByTestId('selection-clear'));
    expect(screen.getByTestId('picker-selection-count')).toHaveTextContent('0');
    expect(
      screen.queryByTestId('selection-row-mock:perp:ETHUSD')
    ).not.toBeInTheDocument();
  });

  it('filters the results by the market-group tabs', async () => {
    await renderPicker();
    await search('BTC');
    await waitFor(
      () =>
        void expect(
          screen.getByTestId('picker-result-mock:perp:BTCUSD')
        ).toBeInTheDocument()
    );
    fireEvent.click(screen.getByTestId('picker-group-us'));
    await waitFor(
      () =>
        void expect(screen.getByTestId('picker-no-results')).toBeInTheDocument()
    );
    fireEvent.click(screen.getByTestId('picker-group-crypto'));
    await waitFor(
      () =>
        void expect(
          screen.getByTestId('picker-result-mock:perp:BTCUSD')
        ).toBeInTheDocument()
    );
  });

  it('surfaces a failed symbol search', async () => {
    const ctx = await renderPicker();
    vi.spyOn(ctx.clients.market, 'listInstruments').mockRejectedValue(
      new Error('search down')
    );
    await search('BTC');
    expect(await screen.findByTestId('picker-search-error')).toHaveTextContent(
      'search down'
    );
    expect(screen.getByTestId('picker-no-results')).toBeInTheDocument();
  });

  it('filters the search by the chosen venue', async () => {
    const ctx = await renderPicker();
    const listInstruments = vi.spyOn(ctx.clients.market, 'listInstruments');
    fireEvent.change(screen.getByTestId('picker-venue'), {
      target: {value: 'mock'},
    });
    expect(screen.getByTestId('picker-venue')).toHaveValue('mock');
    await waitFor(
      () =>
        void expect(listInstruments).toHaveBeenCalledWith(
          expect.objectContaining({venue: 'mock'})
        )
    );
  });

  it('lists the user groups as chips and resolves them', async () => {
    const ctx = createFakeContext();
    vi.spyOn(ctx.multi, 'listInstrumentGroups').mockResolvedValue({
      presets: [],
      user_groups: [
        {
          group_id: 'ug_core',
          name: 'Core basket',
          description: 'My core holdings',
          preset_id: null,
          instrument_ids: ['mock:perp:BTCUSD'],
          revision: 1,
          created_at_ms: 1,
          updated_at_ms: 1,
        },
      ],
      as_of_ms: 1,
    });
    vi.spyOn(ctx.multi, 'resolveGroup').mockResolvedValue({
      group_id: 'ug_core',
      members: ['mock:perp:BTCUSD', 'mock:perp:ETHUSD'],
      resolved_at_ms: 2,
      rule: {},
    });
    rendered = await renderFeature(
      MULTI_BACKTEST_FEATURE,
      'side-panel',
      'multi-backtest',
      ctx
    );
    const chip = await screen.findByTestId('group-chip-ug_core');
    expect(chip).toHaveTextContent('Core basket');
    fireEvent.click(chip);
    await waitFor(
      () =>
        void expect(
          screen.getByTestId('picker-selection-count')
        ).toHaveTextContent('2')
    );
    expect(
      screen.getByTestId('selection-row-mock:perp:ETHUSD')
    ).toBeInTheDocument();
    expect(screen.getByTestId('group-resolved-ug_core')).toHaveTextContent(
      '2 instruments'
    );
  });

  it('resolves a preset chip into the selection with a timestamp', async () => {
    await renderPicker();
    await waitFor(
      () =>
        void expect(
          screen.getByTestId('group-chip-crypto-majors')
        ).toBeInTheDocument()
    );
    fireEvent.click(screen.getByTestId('group-chip-crypto-majors'));
    await waitFor(
      () =>
        void expect(
          screen.getByTestId('picker-selection-count')
        ).toHaveTextContent('3')
    );
    expect(
      screen.getByTestId('selection-row-binance:spot:BTCUSDT')
    ).toBeInTheDocument();
    expect(
      screen.getByTestId('selection-row-binance:spot:ETHUSDT')
    ).toBeInTheDocument();
    expect(
      screen.getByTestId('selection-row-binance:spot:SOLUSDT')
    ).toBeInTheDocument();
    const resolved = screen.getByTestId('group-resolved-crypto-majors');
    expect(resolved).toHaveTextContent('3 instruments');
    expect(resolved).toHaveTextContent('resolved');
  });

  it('caps a top-N chip through its control', async () => {
    await renderPicker();
    await waitFor(
      () =>
        void expect(
          screen.getByTestId('group-chip-crypto-top-n')
        ).toBeInTheDocument()
    );
    fireEvent.change(screen.getByTestId('group-top-n'), {
      target: {value: '2'},
    });
    fireEvent.click(screen.getByTestId('group-chip-crypto-top-n'));
    await waitFor(
      () =>
        void expect(
          screen.getByTestId('picker-selection-count')
        ).toHaveTextContent('2')
    );
    expect(
      screen.getByTestId('selection-row-binance:spot:BTCUSDT')
    ).toBeInTheDocument();
    expect(
      screen.getByTestId('selection-row-binance:spot:ETHUSDT')
    ).toBeInTheDocument();
    expect(
      screen.queryByTestId('selection-row-binance:spot:SOLUSDT')
    ).not.toBeInTheDocument();
  });

  it('imports a watchlist without duplicating instruments', async () => {
    const ctx = await renderPicker();
    await ctx.clients.watchlists.create({
      name: 'Core',
      sections: [
        {
          title: 'Core',
          instrument_ids: ['mock:perp:BTCUSD', 'mock:perp:ETHUSD'],
        },
      ],
    });
    // BTCUSD is already selected through the search; the import must not
    // add it twice.
    await search('BTC');
    await waitFor(
      () =>
        void expect(
          screen.getByTestId('picker-result-mock:perp:BTCUSD')
        ).toBeInTheDocument()
    );
    fireEvent.click(screen.getByTestId('picker-check-mock:perp:BTCUSD'));
    fireEvent.click(screen.getByTestId('watchlist-import-toggle'));
    const menu = screen.getByTestId('watchlist-import-menu');
    await waitFor(
      () => void expect(within(menu).getByText(/Core/)).toBeInTheDocument()
    );
    fireEvent.click(within(menu).getByText(/Core/));
    await waitFor(
      () =>
        void expect(
          screen.getByTestId('picker-selection-count')
        ).toHaveTextContent('2')
    );
    expect(
      screen.getByTestId('selection-row-mock:perp:BTCUSD')
    ).toBeInTheDocument();
    expect(
      screen.getByTestId('selection-row-mock:perp:ETHUSD')
    ).toBeInTheDocument();
  });

  it('surfaces a failed watchlist list with a retry', async () => {
    const ctx = await renderPicker();
    vi.spyOn(ctx.clients.watchlists, 'list').mockRejectedValue(
      new Error('lists down')
    );
    fireEvent.click(screen.getByTestId('watchlist-import-toggle'));
    const menu = screen.getByTestId('watchlist-import-menu');
    // The rejection replaces the loading entry with the error message and
    // a retry button instead of loading forever.
    expect(
      await within(menu).findByTestId('watchlist-import-error')
    ).toHaveTextContent('lists down');
    expect(
      within(menu).getByTestId('watchlist-import-retry')
    ).toBeInTheDocument();
    expect(within(menu).queryByText('Loading…')).not.toBeInTheDocument();
    expect(screen.getByTestId('multi-picker')).toBeInTheDocument();
  });

  it('retries a failed watchlist list and recovers', async () => {
    const ctx = await renderPicker();
    const listSpy = vi
      .spyOn(ctx.clients.watchlists, 'list')
      .mockRejectedValueOnce(new Error('lists down'));
    fireEvent.click(screen.getByTestId('watchlist-import-toggle'));
    const menu = screen.getByTestId('watchlist-import-menu');
    await within(menu).findByTestId('watchlist-import-error');
    // The retry re-calls the listing; this time it answers and the menu
    // shows the saved lists.
    fireEvent.click(within(menu).getByTestId('watchlist-import-retry'));
    expect(listSpy).toHaveBeenCalledTimes(2);
    await waitFor(
      () =>
        void expect(
          within(menu).queryByTestId('watchlist-import-error')
        ).not.toBeInTheDocument()
    );
    await waitFor(
      () =>
        void expect(
          within(menu).getByText('No saved watchlists.')
        ).toBeInTheDocument()
    );
  });

  it('lists the saved watchlists after an earlier failure', async () => {
    const ctx = await renderPicker();
    await ctx.clients.watchlists.create({
      name: 'Core',
      sections: [
        {
          title: 'Core',
          instrument_ids: ['mock:perp:BTCUSD'],
        },
      ],
    });
    vi.spyOn(ctx.clients.watchlists, 'list').mockRejectedValueOnce(
      new Error('lists down')
    );
    fireEvent.click(screen.getByTestId('watchlist-import-toggle'));
    const menu = screen.getByTestId('watchlist-import-menu');
    await within(menu).findByTestId('watchlist-import-error');
    // Closing and reopening re-calls the listing, which now succeeds; the
    // menu renders the saved lists, not the stale error.
    fireEvent.click(screen.getByTestId('watchlist-import-toggle'));
    fireEvent.click(screen.getByTestId('watchlist-import-toggle'));
    const reopened = screen.getByTestId('watchlist-import-menu');
    await waitFor(
      () => void expect(within(reopened).getByText(/Core/)).toBeInTheDocument()
    );
    expect(
      within(reopened).queryByTestId('watchlist-import-error')
    ).not.toBeInTheDocument();
  });
});
