/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Component tests for the watchlist and screener.
 */

import type {Watchlist} from '@joseph/contracts';
import {fireEvent, screen, waitFor, within} from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import {afterEach, describe, expect, it} from 'vitest';
import {SCREENER_FEATURE} from '../screener';
import {
  createFakeContext,
  renderFeature,
  type RenderedFeature,
} from '../trading/testing/fake-context';
import {WATCHLIST_FEATURE, WATCHLIST_TOGGLE_COMMAND} from './index';
import {moveItem} from './watchlist-panel';

let rendered: RenderedFeature | null = null;

afterEach(() => {
  rendered?.dispose();
  rendered = null;
});

/**
 * Reads the saved lists of a rendered feature.
 * @param feature Rendered feature.
 * @return Lists as the (DEMO) service holds them.
 */
async function savedLists(feature: RenderedFeature): Promise<Watchlist[]> {
  return (await feature.ctx.clients.watchlists.list()).watchlists;
}

/**
 * Lists the instruments of the first saved list.
 * @param feature Rendered feature.
 * @return Instrument ids in order.
 */
async function firstListIds(feature: RenderedFeature): Promise<string[]> {
  const [first] = await savedLists(feature);
  return first ? first.sections.flatMap(s => s.instrument_ids) : [];
}

describe('watchlist', () => {
  it('shows exact-venue rows with prices and selects on click', async () => {
    rendered = await renderFeature(WATCHLIST_FEATURE, 'side-panel');
    const row = await screen.findByTestId('watch-row-mock:perp:ETHUSD');
    await waitFor(
      () => void expect(within(row).getByText('3,400')).toBeInTheDocument()
    );
    expect(within(row).getByText('+1.25%')).toBeInTheDocument();
    await userEvent.setup().click(row);
    expect(rendered.ctx.selection.get().instrumentId).toBe('mock:perp:ETHUSD');
  });

  it('fills the first saved list from the earlier local rows', async () => {
    const ctx = createFakeContext();
    ctx.settings.write({items: ['mock:perp:SOLUSD', 'not-an-id']});
    rendered = await renderFeature(
      WATCHLIST_FEATURE,
      'side-panel',
      undefined,
      ctx
    );
    await screen.findByTestId('watch-row-mock:perp:SOLUSD');
    const [list] = await savedLists(rendered);
    expect(list?.name).toBe('Watchlist');
    expect(await firstListIds(rendered)).toEqual(['mock:perp:SOLUSD']);
  });

  it('removes rows and saves the list', async () => {
    rendered = await renderFeature(WATCHLIST_FEATURE, 'side-panel');
    await userEvent.setup().click(
      await screen.findByRole('button', {
        name: 'Remove mock:perp:SOLUSD from watchlist',
      })
    );
    await waitFor(
      () =>
        void expect(
          screen.queryByTestId('watch-row-mock:perp:SOLUSD')
        ).not.toBeInTheDocument()
    );
    expect(await firstListIds(rendered)).toEqual([
      'mock:perp:BTCUSD',
      'mock:perp:ETHUSD',
    ]);
  });

  it('adds an instrument from search', async () => {
    const ctx = createFakeContext();
    ctx.settings.write({items: []});
    rendered = await renderFeature(
      WATCHLIST_FEATURE,
      'side-panel',
      undefined,
      ctx
    );
    expect(
      await screen.findByText('Your watchlist is empty')
    ).toBeInTheDocument();
    const user = userEvent.setup();
    await user.type(
      screen.getByRole('textbox', {name: 'Add instrument'}),
      'SOL'
    );
    await user.click(await screen.findByRole('button', {name: /SOLUSD/}));
    expect(
      await screen.findByTestId('watch-row-mock:perp:SOLUSD')
    ).toBeInTheDocument();
  });

  it('navigates and reorders with the keyboard', async () => {
    rendered = await renderFeature(WATCHLIST_FEATURE, 'side-panel');
    const first = await screen.findByTestId('watch-row-mock:perp:BTCUSD');
    first.focus();
    const user = userEvent.setup();
    await user.keyboard('{ArrowDown}{Enter}');
    expect(rendered.ctx.selection.get().instrumentId).toBe('mock:perp:ETHUSD');
    await user.keyboard('{Alt>}{ArrowUp}{/Alt}');
    const feature = rendered;
    await waitFor(
      async () =>
        void expect((await firstListIds(feature))[0]).toBe('mock:perp:ETHUSD')
    );
  });

  it('creates, switches and remembers lists', async () => {
    rendered = await renderFeature(WATCHLIST_FEATURE, 'side-panel');
    const published: string[] = [];
    rendered.ctx.events.on('watchlist.active', list => {
      published.push(list.name);
    });
    const user = userEvent.setup();
    await screen.findByTestId('watch-row-mock:perp:BTCUSD');
    await user.click(screen.getByTestId('watchlist-menu'));
    await user.click(screen.getByTestId('watchlist-new'));
    await user.type(
      screen.getByRole('textbox', {name: 'New list name'}),
      'Alts{Enter}'
    );
    expect(
      await screen.findByRole('tab', {name: 'Alts', selected: true})
    ).toBeInTheDocument();
    expect(await screen.findByText('Your watchlist is empty')).toBeVisible();
    expect(published).toContain('Alts');
    const lists = await savedLists(rendered);
    expect(lists.map(list => list.name)).toEqual(['Watchlist', 'Alts']);
    expect(rendered.ctx.settings.read<{activeId?: string}>({}).activeId).toBe(
      lists[1]?.watchlist_id
    );
    await user.click(screen.getByRole('tab', {name: 'Watchlist'}));
    expect(
      await screen.findByTestId('watch-row-mock:perp:BTCUSD')
    ).toBeInTheDocument();
  });

  it('adds sections, moves rows into them and folds them', async () => {
    rendered = await renderFeature(WATCHLIST_FEATURE, 'side-panel');
    const user = userEvent.setup();
    await screen.findByTestId('watch-row-mock:perp:SOLUSD');
    await user.click(screen.getByTestId('watchlist-menu'));
    await user.click(screen.getByTestId('watchlist-add-section'));
    await user.type(
      screen.getByRole('textbox', {name: 'Section title'}),
      'Majors{Enter}'
    );
    await screen.findByTestId('watch-heading-Majors');
    await user.click(
      screen.getByRole('button', {name: 'More actions for mock:perp:SOLUSD'})
    );
    await user.click(screen.getByRole('menuitem', {name: 'Move to Majors'}));
    const section = await screen.findByTestId('watch-section-s2');
    await waitFor(
      () =>
        void expect(
          within(section).getByTestId('watch-row-mock:perp:SOLUSD')
        ).toBeInTheDocument()
    );
    await user.click(within(section).getByRole('button', {expanded: true}));
    await waitFor(
      () =>
        void expect(
          screen.queryByTestId('watch-row-mock:perp:SOLUSD')
        ).not.toBeInTheDocument()
    );
    const [list] = await savedLists(rendered);
    expect(list?.sections[1]).toMatchObject({
      title: 'Majors',
      collapsed: true,
      instrument_ids: ['mock:perp:SOLUSD'],
    });
  });

  it('reorders and moves rows by drag and drop', async () => {
    rendered = await renderFeature(WATCHLIST_FEATURE, 'side-panel');
    const btc = await screen.findByTestId('watch-row-mock:perp:BTCUSD');
    const sol = screen.getByTestId('watch-row-mock:perp:SOLUSD');
    fireEvent.dragStart(sol, {dataTransfer: dataTransfer()});
    fireEvent.dragOver(btc, {dataTransfer: dataTransfer()});
    fireEvent.drop(btc, {dataTransfer: dataTransfer()});
    const feature = rendered;
    await waitFor(
      async () =>
        void expect(await firstListIds(feature)).toEqual([
          'mock:perp:SOLUSD',
          'mock:perp:BTCUSD',
          'mock:perp:ETHUSD',
        ])
    );
  });

  it('toggles an instrument in the open list by command', async () => {
    rendered = await renderFeature(WATCHLIST_FEATURE, 'side-panel');
    await screen.findByTestId('watch-row-mock:perp:BTCUSD');
    await rendered.ctx.commands.execute(WATCHLIST_TOGGLE_COMMAND, {
      instrumentId: 'mock:stock:ACME',
    });
    expect(await firstListIds(rendered)).toContain('mock:stock:ACME');
    await rendered.ctx.commands.execute(WATCHLIST_TOGGLE_COMMAND, {
      instrumentId: 'mock:stock:ACME',
    });
    expect(await firstListIds(rendered)).not.toContain('mock:stock:ACME');
  });

  it('moves items within bounds', () => {
    expect(moveItem(['a', 'b', 'c'], 0, -1)).toEqual(['a', 'b', 'c']);
    expect(moveItem(['a', 'b', 'c'], 2, -1)).toEqual(['a', 'c', 'b']);
  });
});

/**
 * Builds a minimal drag data store for synthetic drag events.
 * @return Data transfer whose data is kept between calls.
 */
function dataTransfer(): Pick<
  DataTransfer,
  'setData' | 'getData' | 'effectAllowed'
> {
  return {
    setData: () => undefined,
    getData: () => '',
    effectAllowed: 'move',
  };
}

describe('screener', () => {
  it('scans the built-in Liquidity qualification filter by default', async () => {
    rendered = await renderFeature(SCREENER_FEATURE, 'side-panel');
    const user = userEvent.setup();
    const run = await screen.findByTestId('screener-run');
    await waitFor(() => void expect(run).toBeEnabled());
    expect(screen.getByLabelText('Filter 1')).toHaveValue(
      'builtin:liquidity-qualification'
    );
    await user.click(run);
    const row = await screen.findByTestId(
      'screener-row-mock:perp:BTCUSD',
      {},
      {timeout: 5000}
    );
    await waitFor(
      () =>
        void expect(screen.getByTestId('screener-progress')).toHaveTextContent(
          /complete/
        ),
      {timeout: 5000}
    );
    expect(
      screen.queryByTestId('screener-row-mock:rate:UST10Y')
    ).not.toBeInTheDocument();
    await user.click(row);
    expect(rendered.ctx.selection.get().instrumentId).toBe('mock:perp:BTCUSD');
    expect(screen.getByText(/Missing data is reported as unavailable/)).toBe(
      screen.getByText(/Filters: Liquidity qualification\./)
    );
  });

  it('combines filters with AND and lists missing data separately', async () => {
    rendered = await renderFeature(SCREENER_FEATURE, 'side-panel');
    const user = userEvent.setup();
    const add = await screen.findByTestId('screener-add-filter');
    await waitFor(() => void expect(add).toBeEnabled());
    await user.selectOptions(
      screen.getByLabelText('Filter 1'),
      'builtin:rsi-range'
    );
    await user.click(add);
    await user.selectOptions(
      screen.getByLabelText('Filter 2'),
      'builtin:price'
    );
    const value = screen.getByLabelText('Value', {
      selector: '#screener-1-value',
    });
    await user.clear(value);
    await user.type(value, '1000000000');
    await user.click(screen.getByTestId('screener-run'));
    await waitFor(
      () =>
        void expect(screen.getByTestId('screener-progress')).toHaveTextContent(
          /complete .* 0 matches/
        ),
      {timeout: 5000}
    );
    expect(
      screen.getByText('No instrument matched every filter.')
    ).toBeVisible();
  });
});
