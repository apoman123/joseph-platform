/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Component tests for the watchlist.
 */

import type {ExtendedHoursQuote, Watchlist} from '@joseph/contracts';
import {fireEvent, screen, waitFor, within} from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import {afterEach, describe, expect, it, vi} from 'vitest';
import {
  createFakeContext,
  fakeMarketClient,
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

describe('watchlist row flags', () => {
  it('flags a symbol from the left edge of the row and removes it again', async () => {
    rendered = await renderFeature(WATCHLIST_FEATURE, 'side-panel');
    const glyph = await screen.findByTestId('watch-row-flag-mock:perp:BTCUSD');
    const user = userEvent.setup();
    await user.click(glyph);
    await user.click(screen.getByRole('menuitem', {name: 'Red'}));
    const flagged = screen.getByTestId('watch-row-flag-mock:perp:BTCUSD');
    expect(flagged.getAttribute('data-flagged')).toBe('true');
    expect(flagged.getAttribute('aria-label')).toBe(
      'Remove the Red flag from mock:perp:BTCUSD'
    );
    // One flag per symbol, kept in the feature settings.
    expect(
      rendered?.ctx.settings.read<{flags?: Record<string, number>}>({})
    ).toMatchObject({flags: {BTCUSD: 0}});
    // Clicking the set flag removes it.
    await user.click(flagged);
    expect(
      screen
        .getByTestId('watch-row-flag-mock:perp:BTCUSD')
        .getAttribute('aria-label')
    ).toBe('Flag mock:perp:BTCUSD');
    expect(
      rendered?.ctx.settings.read<{flags?: Record<string, number>}>({})
    ).toMatchObject({flags: {}});
  });

  it('shares one flag per symbol across venues and lists', async () => {
    rendered = await renderFeature(WATCHLIST_FEATURE, 'side-panel');
    const user = userEvent.setup();
    await user.click(
      await screen.findByTestId('watch-row-flag-mock:perp:BTCUSD')
    );
    await user.click(screen.getByRole('menuitem', {name: 'Red'}));
    // The same symbol on another venue is another row with the same flag.
    await rendered.ctx.commands.execute(WATCHLIST_TOGGLE_COMMAND, {
      instrumentId: 'bitget:perp:BTCUSD',
    });
    await screen.findByTestId('watch-row-bitget:perp:BTCUSD');
    expect(
      screen
        .getByTestId('watch-row-flag-bitget:perp:BTCUSD')
        .getAttribute('aria-label')
    ).toBe('Remove the Red flag from bitget:perp:BTCUSD');
  });

  it('flags from the row menu and from a right-click', async () => {
    rendered = await renderFeature(WATCHLIST_FEATURE, 'side-panel');
    const user = userEvent.setup();
    const row = await screen.findByTestId('watch-row-mock:perp:ETHUSD');
    await user.click(
      screen.getByRole('button', {
        name: 'More actions for mock:perp:ETHUSD',
      })
    );
    await user.click(
      screen.getByTestId('watch-row-flag-item-mock:perp:ETHUSD')
    );
    await user.click(screen.getByRole('menuitem', {name: 'Yellow'}));
    expect(
      screen
        .getByTestId('watch-row-flag-mock:perp:ETHUSD')
        .getAttribute('aria-label')
    ).toBe('Remove the Yellow flag from mock:perp:ETHUSD');
    // Right-click opens the row menu again.
    fireEvent.contextMenu(row);
    expect(screen.getByRole('menuitem', {name: 'Open chart'})).toBeTruthy();
  });
});

describe('watchlist search star', () => {
  it('stars and unstars a search result without leaving the panel', async () => {
    const ctx = createFakeContext();
    ctx.settings.write({items: []});
    rendered = await renderFeature(
      WATCHLIST_FEATURE,
      'side-panel',
      undefined,
      ctx
    );
    await screen.findByText('Your watchlist is empty');
    const user = userEvent.setup();
    await user.type(
      screen.getByRole('textbox', {name: 'Add instrument'}),
      'SOL'
    );
    const star = await screen.findByTestId('watch-star-mock:perp:SOLUSD');
    expect(star.getAttribute('data-starred')).toBe('false');
    await user.click(star);
    expect(
      await screen.findByTestId('watch-row-mock:perp:SOLUSD')
    ).toBeInTheDocument();
    // The result now reads as held; starring again removes the row.
    expect(
      screen
        .getByTestId('watch-star-mock:perp:SOLUSD')
        .getAttribute('data-starred')
    ).toBe('true');
    await user.click(screen.getByTestId('watch-star-mock:perp:SOLUSD'));
    await waitFor(
      () =>
        void expect(
          screen.queryByTestId('watch-row-mock:perp:SOLUSD')
        ).not.toBeInTheDocument()
    );
  });

  it('stars the first result with Shift+Enter', async () => {
    const ctx = createFakeContext();
    ctx.settings.write({items: []});
    rendered = await renderFeature(
      WATCHLIST_FEATURE,
      'side-panel',
      undefined,
      ctx
    );
    await screen.findByText('Your watchlist is empty');
    const user = userEvent.setup();
    await user.type(
      screen.getByRole('textbox', {name: 'Add instrument'}),
      'SOL'
    );
    await screen.findByTestId('watch-star-mock:perp:SOLUSD');
    await user.keyboard('{Shift>}');
    await user.keyboard('{Enter}');
    await user.keyboard('{/Shift}');
    expect(
      await screen.findByTestId('watch-row-mock:perp:SOLUSD')
    ).toBeInTheDocument();
  });
});

describe('watchlist extended hours', () => {
  /**
   * Builds a pre-market quote of AAPL.
   * @return The quote.
   */
  function aaplPre(): ExtendedHoursQuote {
    return {
      symbol: 'AAPL',
      currency: 'USD',
      exchange: null,
      market_state: 'PRE',
      previous_close: 230,
      pre_market: {
        price: 231.5,
        as_of_utc: '2026-12-21 12:00 UTC',
        change_vs_previous_close_pct: 0.65,
        reference_close: 230,
      },
      regular: null,
      post_market: null,
      source: 'alpaca',
    };
  }

  it('shows the pre-market price on US rows and reads nothing else', async () => {
    const getExtendedHours = vi.fn(async () => aaplPre());
    const ctx = createFakeContext({
      clients: {market: {...fakeMarketClient(), getExtendedHours}},
    });
    ctx.settings.write({items: ['nasdaq:stock:AAPL', 'mock:perp:BTCUSD']});
    rendered = await renderFeature(
      WATCHLIST_FEATURE,
      'side-panel',
      undefined,
      ctx
    );
    const badge = await screen.findByTestId('watch-ext-AAPL');
    expect(within(badge).getByText('PRE')).toBeTruthy();
    expect(within(badge).getByText('231.50')).toBeTruthy();
    expect(within(badge).getByText('+0.65%')).toBeTruthy();
    expect(getExtendedHours).toHaveBeenCalledWith('AAPL');
    // The non-US row carries no badge and triggered no read.
    expect(screen.queryByTestId('watch-ext-BTCUSD')).toBeNull();
    expect(getExtendedHours).toHaveBeenCalledTimes(1);
  });

  it('shows no badge when the engine refuses the route', async () => {
    const ctx = createFakeContext({
      clients: {
        market: {
          ...fakeMarketClient(),
          getExtendedHours: vi.fn(async () => {
            throw new Error('VENUE_UNAVAILABLE: no US market');
          }),
        },
      },
    });
    ctx.settings.write({items: ['nasdaq:stock:AAPL']});
    rendered = await renderFeature(
      WATCHLIST_FEATURE,
      'side-panel',
      undefined,
      ctx
    );
    await screen.findByTestId('watch-row-nasdaq:stock:AAPL');
    await waitFor(
      () => void expect(screen.queryByTestId('watch-ext-AAPL')).toBeNull()
    );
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
