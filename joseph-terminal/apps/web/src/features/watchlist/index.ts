/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Watchlist feature: the user's named watchlists of
 * exact-venue instruments with live prices, saved by the market engine;
 * selecting a row changes the active chart. Rows carry one flag per
 * symbol (saved in the feature settings, shown in every list), US stock
 * and ETF rows carry their pre/post-market indicator, and it publishes
 * the open list on `watchlist.active` so the symbol search can star rows
 * into it.
 */

import {createStore} from '@joseph/feature-registry';
import {translate} from '@joseph/i18n';
import {createElement} from 'react';
import type {
  WebFeature,
  WebSlotProps,
  WebView,
} from '../../shell/react-bindings';
import {WatchlistBook} from './book';
import {
  normalizeColumns,
  type WatchColumn,
  type WatchSort,
  type WatchlistPrefs,
} from './columns';
import {normalizeFlags} from './flags';
import {instrumentsOf} from './sections';

export type {WatchlistPrefs} from './columns';
import {WatchlistPanel} from './watchlist-panel';

/** Persisted watchlist settings (schema version 1). */
export interface WatchlistSettings {
  /**
   * Rows of the earlier single local list; read once to fill the first
   * server list.
   */
  items?: string[];
  /** Open list id. */
  activeId?: string | null;
  /** Visible columns. */
  columns?: WatchColumn[];
  /** Sort (null keeps the manual order). */
  sort?: WatchSort | null;
  /** Row source: the user's list or the engine's qualified perpetuals. */
  source?: 'mine' | 'qualified';
  /** Flags by symbol (the palette index; see `flags.ts`). */
  flags?: Record<string, number>;
}

/**
 * Reads view preferences from stored settings defensively (they may come
 * from an older or edited store).
 * @param stored Stored settings.
 * @return Preferences; unknown columns, a malformed sort and an unknown
 *     source fall back to the defaults, the manual order and `mine`.
 */
export function prefsFromSettings(stored: WatchlistSettings): WatchlistPrefs {
  const sort = stored.sort;
  return {
    columns: normalizeColumns(stored.columns),
    sort:
      sort &&
      typeof sort.key === 'string' &&
      (sort.dir === 'asc' || sort.dir === 'desc')
        ? sort
        : null,
    source: stored.source === 'qualified' ? 'qualified' : 'mine',
  };
}

/** Command that appends `{instrumentId}` (default: the active chart) to the open list. */
export const WATCHLIST_ADD_COMMAND = 'watchlist.add';

/**
 * Command that adds `{instrumentId}` to the open list, or removes it when
 * the list holds it (the star in symbol search).
 */
export const WATCHLIST_TOGGLE_COMMAND = 'watchlist.toggle';

/** Default rows in DEMO mode. */
export const DEMO_WATCHLIST: readonly string[] = [
  'mock:perp:BTCUSD',
  'mock:perp:ETHUSD',
  'mock:perp:SOLUSD',
];

/** Default rows with a live backend (one contract per venue, never merged). */
export const LIVE_WATCHLIST: readonly string[] = [
  'binance:perp:BTCUSDT',
  'hyperliquid:perp:BTC',
  'binance:perp:ETHUSDT',
  'hyperliquid:perp:ETH',
  'bitget:perp:BTCUSDT',
];

/**
 * Reads the instrument id of a command argument.
 * @param args Command argument.
 * @return `instrumentId` when it is a non-empty string, else null.
 */
function instrumentArg(args: unknown): string | null {
  const wanted = (args as {instrumentId?: unknown} | undefined)?.instrumentId;
  return typeof wanted === 'string' && wanted ? wanted : null;
}

/** The watchlist feature; it persists the open list, columns, sort and source. */
export const WATCHLIST_FEATURE: WebFeature = {
  manifest: {
    id: 'watchlist',
    version: '2.0.0',
    owner: 'terminal-trading',
    displayName: 'Watchlist',
    description:
      'Named watchlists in sections with last price, change, volume, funding, row flags, US pre/post-market prices and data freshness.',
    uiSlots: ['side-panel'],
    requiredCapabilities: ['market'],
    permissions: ['market:read'],
    settingsSchemaVersion: 1,
    contractVersion: 1,
    removal: {
      notes:
        'Watchlists stay saved on the market engine and reappear if the feature is restored.',
    },
  },
  activate(ctx) {
    const stored = ctx.settings.read<WatchlistSettings>({});
    const legacy = Array.isArray(stored.items)
      ? stored.items
      : ctx.clients.demo
        ? DEMO_WATCHLIST
        : LIVE_WATCHLIST;
    const book = new WatchlistBook(ctx.clients.watchlists, {
      activeId: typeof stored.activeId === 'string' ? stored.activeId : null,
      legacyItems: legacy,
    });
    const prefs = createStore<WatchlistPrefs>(prefsFromSettings(stored));
    const flags = createStore<Record<string, number>>(
      normalizeFlags(stored.flags)
    );
    const persist = () => {
      const view = prefs.get();
      const {activeId} = book.state.get();
      ctx.settings.write<WatchlistSettings>({
        ...(Array.isArray(stored.items) ? {items: stored.items} : {}),
        activeId,
        columns: [...view.columns],
        sort: view.sort,
        source: view.source,
        flags: {...flags.get()},
      });
    };
    const publish = () => {
      const list = book.active();
      ctx.events.emit('watchlist.active', {
        watchlistId: list?.watchlist_id ?? null,
        name: list?.name ?? '',
        instrumentIds: list ? instrumentsOf(list) : [],
      });
    };
    const offBook = book.state.subscribe(() => {
      persist();
      publish();
    });
    const offPrefs = prefs.subscribe(persist);
    const offFlags = flags.subscribe(persist);
    void book.load();
    /**
     * Renders the panel bound to the feature's lists and preferences.
     * @param props Slot props.
     * @return Element.
     */
    function WatchlistSlot(props: WebSlotProps) {
      return createElement(WatchlistPanel, {
        ctx: props.ctx,
        book,
        prefs,
        flags,
      });
    }
    const view: WebView = WatchlistSlot;
    const removeAdd = ctx.commands.register({
      id: WATCHLIST_ADD_COMMAND,
      title: 'Add active chart to watchlist',
      run: async args => {
        const instrumentId =
          instrumentArg(args) ?? ctx.selection.get().instrumentId;
        const list = book.active();
        if (!list) {
          ctx.notifier.notify(
            translate('Open a watchlist first.', 'features-other'),
            'warning'
          );
          return;
        }
        if (instrumentsOf(list).includes(instrumentId)) {
          ctx.notifier.notify(
            translate(
              '{{instrument}} is already in {{list}}.',
              'features-other',
              {instrument: instrumentId, list: list.name}
            )
          );
          return;
        }
        if (await book.add(instrumentId)) {
          ctx.notifier.notify(
            translate('{{instrument}} added to {{list}}.', 'features-other', {
              instrument: instrumentId,
              list: list.name,
            }),
            'success'
          );
        }
      },
    });
    const removeToggle = ctx.commands.register({
      id: WATCHLIST_TOGGLE_COMMAND,
      title: 'Add to or remove from the open watchlist',
      run: async args => {
        const instrumentId =
          instrumentArg(args) ?? ctx.selection.get().instrumentId;
        const name = book.active()?.name ?? '';
        const outcome = await book.toggle(instrumentId);
        if (outcome === 'added') {
          ctx.notifier.notify(
            translate('{{instrument}} added to {{list}}.', 'features-other', {
              instrument: instrumentId,
              list: name,
            }),
            'success'
          );
        } else if (outcome === 'removed') {
          ctx.notifier.notify(
            translate(
              '{{instrument}} removed from {{list}}.',
              'features-other',
              {instrument: instrumentId, list: name}
            )
          );
        }
      },
    });
    const remove = ctx.slots.contribute('side-panel', {
      id: 'watchlist',
      title: 'Watchlist',
      order: 10,
      icon: 'list',
      view,
    });
    return () => {
      remove();
      removeAdd();
      removeToggle();
      offBook();
      offPrefs();
      offFlags();
      ctx.events.emit('watchlist.active', {
        watchlistId: null,
        name: '',
        instrumentIds: [],
      });
    };
  },
};
