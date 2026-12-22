/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The user's watchlists as the feature holds them: loaded
 * from and saved to the market engine (`/v1/watchlists`), one change at a
 * time so each is made from the revision the previous one left.
 */

import type {
  Watchlist,
  WatchlistSection,
  WatchlistsClient,
} from '@joseph/contracts';
import {
  createStore,
  type ReadableStore,
  type WritableStore,
} from '@joseph/feature-registry';
import {translate} from '@joseph/i18n';
import {instrumentsOf} from './sections';

/** Instrument ids a list may hold (the service's pattern). */
const INSTRUMENT_ID =
  /^(bybit|okx|coinbase|kraken|deriv|binance|hyperliquid|lighter|bitget|mexc|twse|tpex|nasdaq|nyse|cboe|treasury|mock):(perp|spot|future|stock|etf|rate):[A-Za-z0-9._/-]{1,64}$/;

/** Name of the list created for a user without one. */
export const FIRST_LIST_NAME = 'Watchlist';

/** What the feature knows about the user's watchlists. */
export interface WatchlistBookState {
  /** Lists, oldest first. */
  lists: readonly Watchlist[];
  /** Open list id, or null before the lists load or without any. */
  activeId: string | null;
  /** Whether the first load finished. */
  loaded: boolean;
  /** Message of the last failed load or change, or null. */
  error: string | null;
}

/** Options of a book. */
export interface WatchlistBookOptions {
  /** List to open first (saved in the feature settings). */
  activeId?: string | null;
  /** Rows of the earlier single local list, for the first server list. */
  legacyItems?: readonly string[];
}

/**
 * Returns a refusal's message.
 * @param error Thrown value.
 * @return Message for the user.
 */
function messageOf(error: unknown): string {
  if (
    typeof error === 'object' &&
    error !== null &&
    'body' in error &&
    typeof (error as {body?: {message?: unknown}}).body?.message === 'string'
  ) {
    // `ApiError` carries the service's contract error body.
    return (error as {body: {message: string}}).body.message;
  }
  return error instanceof Error
    ? error.message
    : translate('Request failed', 'features-other');
}

/** The user's watchlists, kept in step with the market engine. */
export class WatchlistBook {
  private readonly store: WritableStore<WatchlistBookState>;
  /** Book state (lists, open list, load state, last error). */
  readonly state: ReadableStore<WatchlistBookState>;
  private queue: Promise<unknown> = Promise.resolve();

  /**
   * Creates a book; call `load` to fetch the lists.
   * @param client Watchlists client.
   * @param options Initial list and earlier local rows.
   */
  constructor(
    private readonly client: WatchlistsClient,
    private readonly options: WatchlistBookOptions = {}
  ) {
    this.store = createStore<WatchlistBookState>({
      lists: [],
      activeId: options.activeId ?? null,
      loaded: false,
      error: null,
    });
    this.state = this.store;
  }

  /**
   * Returns the open list.
   * @return Open list, or null.
   */
  active(): Watchlist | null {
    const {lists, activeId} = this.store.get();
    return lists.find(list => list.watchlist_id === activeId) ?? null;
  }

  /**
   * Runs a change after the ones before it.
   * @param change Change to run.
   * @return The change's result, or undefined when it failed (the error
   *     is kept in the state).
   */
  private run<T>(change: () => Promise<T>): Promise<T | undefined> {
    const next = this.queue.then(change).then(
      result => {
        this.store.update(state => ({...state, error: null}));
        return result;
      },
      (error: unknown) => {
        this.store.update(state => ({...state, error: messageOf(error)}));
        return undefined;
      }
    );
    this.queue = next;
    return next;
  }

  /**
   * Stores a list the service answered with.
   * @param list Saved list.
   * @param open Whether to open it.
   */
  private put(list: Watchlist, open = false): void {
    this.store.update(state => {
      const known = state.lists.some(
        item => item.watchlist_id === list.watchlist_id
      );
      return {
        ...state,
        lists: known
          ? state.lists.map(item =>
              item.watchlist_id === list.watchlist_id ? list : item
            )
          : [...state.lists, list],
        activeId: open ? list.watchlist_id : state.activeId,
      };
    });
  }

  /**
   * Loads the lists; a user without any gets one named "Watchlist" with
   * the rows of the earlier local list.
   * @return Completion.
   */
  async load(): Promise<void> {
    await this.run(async () => {
      let {watchlists} = await this.client.list();
      if (watchlists.length === 0) {
        const rows = [
          ...new Set(
            (this.options.legacyItems ?? []).filter(id =>
              INSTRUMENT_ID.test(id)
            )
          ),
        ].slice(0, 1000);
        watchlists = [
          await this.client.create({
            name: FIRST_LIST_NAME,
            sections: [{instrument_ids: rows}],
          }),
        ];
      }
      this.store.update(state => ({
        ...state,
        lists: watchlists,
        activeId: watchlists.some(list => list.watchlist_id === state.activeId)
          ? state.activeId
          : (watchlists[0]?.watchlist_id ?? null),
        loaded: true,
      }));
    });
    this.store.update(state => ({...state, loaded: true}));
  }

  /**
   * Opens a list.
   * @param watchlistId List id.
   */
  select(watchlistId: string): void {
    this.store.update(state => ({...state, activeId: watchlistId}));
  }

  /**
   * Creates and opens a list.
   * @param name List name.
   * @return The new list, or undefined when refused.
   */
  create(name: string): Promise<Watchlist | undefined> {
    return this.run(async () => {
      const list = await this.client.create({name});
      this.put(list, true);
      return list;
    });
  }

  /**
   * Renames the open list.
   * @param name New name.
   * @return The renamed list, or undefined when refused.
   */
  rename(name: string): Promise<Watchlist | undefined> {
    return this.run(async () => {
      const list = this.requireActive();
      const saved = await this.client.replace(list.watchlist_id, {
        name,
        revision: list.revision,
      });
      this.put(saved);
      return saved;
    });
  }

  /**
   * Deletes the open list and opens the first remaining one.
   * @return Completion.
   */
  async remove(): Promise<void> {
    await this.run(async () => {
      const list = this.requireActive();
      await this.client.remove(list.watchlist_id);
      this.store.update(state => {
        const lists = state.lists.filter(
          item => item.watchlist_id !== list.watchlist_id
        );
        return {...state, lists, activeId: lists[0]?.watchlist_id ?? null};
      });
    });
  }

  /**
   * Replaces the open list's sections with an edit of the current ones,
   * showing the result at once and saving it at that list's revision.
   * @param edit Pure edit of the sections.
   * @return The saved list, or undefined when refused (the lists reload).
   */
  edit(
    edit: (sections: readonly WatchlistSection[]) => WatchlistSection[]
  ): Promise<Watchlist | undefined> {
    return this.run(async () => {
      const list = this.requireActive();
      const [first, ...rest] = edit(list.sections);
      if (!first) return list;
      this.put({...list, sections: [first, ...rest]});
      try {
        const saved = await this.client.replace(list.watchlist_id, {
          name: list.name,
          sections: [first, ...rest],
          revision: list.revision,
        });
        this.put(saved);
        return saved;
      } catch (error) {
        // Show what the service holds rather than the refused edit.
        this.put(list);
        void this.refresh(list.watchlist_id);
        throw error;
      }
    });
  }

  /**
   * Re-reads one list after a refused change.
   * @param watchlistId List id.
   * @return Completion; a failed read leaves the list as it was.
   */
  private async refresh(watchlistId: string): Promise<void> {
    try {
      this.put(await this.client.get(watchlistId));
    } catch {
      // The error of the refused change is already shown.
    }
  }

  /**
   * Adds an instrument to the open list.
   * @param instrumentId Instrument.
   * @param sectionId Section (default the last).
   * @return The list, or undefined when refused.
   */
  add(
    instrumentId: string,
    sectionId?: string
  ): Promise<Watchlist | undefined> {
    return this.run(async () => {
      const list = this.requireActive();
      const saved = await this.client.addItem(list.watchlist_id, {
        instrument_id: instrumentId,
        ...(sectionId === undefined ? {} : {section_id: sectionId}),
      });
      this.put(saved);
      return saved;
    });
  }

  /**
   * Removes an instrument from the open list.
   * @param instrumentId Instrument.
   * @return The list, or undefined when refused.
   */
  removeItem(instrumentId: string): Promise<Watchlist | undefined> {
    return this.run(async () => {
      const list = this.requireActive();
      const saved = await this.client.removeItem(
        list.watchlist_id,
        instrumentId
      );
      this.put(saved);
      return saved;
    });
  }

  /**
   * Adds an instrument to the open list, or removes it when it is there.
   * @param instrumentId Instrument.
   * @return `added`, `removed`, or null without an open list or when
   *     refused.
   */
  async toggle(instrumentId: string): Promise<'added' | 'removed' | null> {
    const list = this.active();
    if (!list) return null;
    const held = instrumentsOf(list).includes(instrumentId);
    const saved = held
      ? await this.removeItem(instrumentId)
      : await this.add(instrumentId);
    if (!saved) return null;
    return held ? 'removed' : 'added';
  }

  /**
   * Returns the open list or throws.
   * @return Open list.
   * @throws Error Without an open list.
   */
  private requireActive(): Watchlist {
    const list = this.active();
    if (!list) throw new Error('Open a watchlist first.');
    return list;
  }
}
