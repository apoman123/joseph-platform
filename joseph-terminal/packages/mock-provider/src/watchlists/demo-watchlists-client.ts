/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview DEMO watchlists: the market engine's `/v1/watchlists`
 * rules and messages (docs/WATCHLISTS_AND_SEARCH.md), kept in memory and,
 * when a storage is injected, saved in the browser.
 */

import {
  ApiError,
  type ErrorCode,
  type Watchlist,
  type WatchlistInput,
  type WatchlistItemInput,
  type WatchlistList,
  type WatchlistSection,
  type WatchlistSectionInput,
  type WatchlistsClient,
} from '@joseph/contracts';

/** Longest list name or section title, in characters. */
const MAX_NAME = 64;
/** Most sections of one list. */
const MAX_SECTIONS = 50;
/** Most instruments of one list. */
const MAX_INSTRUMENTS = 1000;
/** Most lists of one user. */
const MAX_WATCHLISTS = 50;
/** How a refusal describes the instrument ids it expects. */
const INSTRUMENT_EXAMPLE = 'an instrument id such as binance:perp:BTCUSDT';
/** Contract `WatchlistSectionId`. */
const SECTION_ID = /^[A-Za-z0-9_-]{1,32}$/;
/** Instrument ids the market engine accepts in a list. */
const INSTRUMENT_ID =
  /^(bybit|okx|coinbase|kraken|deriv|binance|hyperliquid|lighter|bitget|mexc|twse|tpex|nasdaq|nyse|cboe|treasury|mock):(perp|spot|future|stock|etf|rate):[A-Za-z0-9._/-]{1,64}$/;

/** Key/value storage the DEMO lists are saved in (e.g. `localStorage`). */
export interface DemoWatchlistStorage {
  /**
   * Reads a value.
   * @param key Key.
   * @return Stored text, or null.
   */
  getItem(key: string): string | null;
  /**
   * Writes a value.
   * @param key Key.
   * @param value Text to store.
   */
  setItem(key: string, value: string): void;
}

/** Options of the DEMO watchlists client. */
export interface DemoWatchlistsOptions {
  /** Where the lists are saved; omitted keeps them in memory only. */
  storage?: DemoWatchlistStorage | null;
  /** Storage key (default `joseph.demo.watchlists`). */
  key?: string;
  /** Clock in UTC epoch milliseconds. */
  now?: () => number;
  /** Watchlist id generator (tests pin it). */
  newId?: () => string;
}

/**
 * Builds an `ApiError` with a contract error body.
 * @param status HTTP status.
 * @param code Contract error code.
 * @param message Message, worded as the market engine words it.
 * @return Error to throw.
 */
function refusal(status: number, code: ErrorCode, message: string): ApiError {
  return new ApiError(status, {
    code,
    message,
    trace_id: 'demo',
    retryable: false,
    field_errors: [],
  });
}

/**
 * Builds a 422 `VALIDATION_FAILED` refusal.
 * @param message Message.
 * @return Error to throw.
 */
function invalid(message: string): ApiError {
  return refusal(422, 'VALIDATION_FAILED', message);
}

/**
 * Draws a random watchlist id.
 * @return `wl_` and 16 lowercase hexadecimal digits.
 */
function randomId(): string {
  const bytes = new Uint8Array(8);
  globalThis.crypto.getRandomValues(bytes);
  return `wl_${[...bytes].map(b => b.toString(16).padStart(2, '0')).join('')}`;
}

/**
 * Counts code points, as the services count characters.
 * @param text Text.
 * @return Length in code points.
 */
function length(text: string): number {
  return [...text].length;
}

/**
 * Checks a list name.
 * @param name Requested name.
 * @return The name without surrounding spaces.
 * @throws ApiError 422 when it is empty or too long.
 */
export function normalizeWatchlistName(name: string): string {
  const trimmed = name.trim();
  const size = length(trimmed);
  if (size < 1 || size > MAX_NAME) {
    throw invalid(`name must have 1 to ${MAX_NAME} characters`);
  }
  return trimmed;
}

/**
 * Checks sections and assigns missing section ids, like the services.
 * @param sections Requested sections.
 * @return Sections with titles stripped and ids `s<n>` assigned.
 * @throws ApiError 422 on the first broken rule.
 */
export function normalizeWatchlistSections(
  sections: readonly WatchlistSectionInput[]
): WatchlistSection[] {
  if (sections.length < 1 || sections.length > MAX_SECTIONS) {
    throw invalid(`a watchlist has 1 to ${MAX_SECTIONS} sections`);
  }
  const used = new Set<string>();
  const listed = new Set<string>();
  sections.forEach((section, i) => {
    const id = section.section_id;
    if (id !== undefined) {
      if (!SECTION_ID.test(id)) {
        throw invalid(
          `sections[${i}].section_id must be 1 to 32 letters, digits, _ or -`
        );
      }
      if (used.has(id)) throw invalid(`section id ${id} is used twice`);
      used.add(id);
    }
    const title = (section.title ?? '').trim();
    if (length(title) > MAX_NAME) {
      throw invalid(
        `sections[${i}].title must have at most ${MAX_NAME} characters`
      );
    }
    if (i > 0 && !title) {
      throw invalid(
        `sections[${i}].title is empty; only the first section may be untitled`
      );
    }
    (section.instrument_ids ?? []).forEach((item, j) => {
      if (!INSTRUMENT_ID.test(item)) {
        throw invalid(
          `sections[${i}].instrument_ids[${j}] is not ${INSTRUMENT_EXAMPLE}`
        );
      }
      if (listed.has(item)) throw invalid(`${item} is listed twice`);
      listed.add(item);
    });
  });
  if (listed.size > MAX_INSTRUMENTS) {
    throw invalid(`a watchlist holds at most ${MAX_INSTRUMENTS} instruments`);
  }
  let number = 1;
  return sections.map(section => {
    let id = section.section_id;
    if (id === undefined) {
      while (used.has(`s${number}`)) {
        number += 1;
      }
      id = `s${number}`;
      used.add(id);
    }
    return {
      section_id: id,
      title: (section.title ?? '').trim(),
      collapsed: section.collapsed ?? false,
      instrument_ids: [...(section.instrument_ids ?? [])],
    };
  });
}

/**
 * DEMO implementation of `WatchlistsClient` with the services' rules.
 */
export class DemoWatchlistsClient implements WatchlistsClient {
  private readonly lists: Watchlist[];
  private readonly key: string;
  private readonly now: () => number;
  private readonly newId: () => string;

  /**
   * Creates the client, loading saved lists from the storage.
   * @param options Storage, key, clock and id generator.
   */
  constructor(private readonly options: DemoWatchlistsOptions = {}) {
    this.key = options.key ?? 'joseph.demo.watchlists';
    this.now = options.now ?? Date.now;
    this.newId = options.newId ?? randomId;
    this.lists = this.load();
  }

  /**
   * Reads the saved lists defensively.
   * @return Saved lists, or none when absent or unreadable.
   */
  private load(): Watchlist[] {
    try {
      const text = this.options.storage?.getItem(this.key);
      const parsed: unknown = text ? JSON.parse(text) : [];
      // Written by `save` below; an edited value fails the shape check.
      return Array.isArray(parsed)
        ? (parsed as Watchlist[]).filter(
            item =>
              typeof item?.watchlist_id === 'string' &&
              Array.isArray(item.sections) &&
              item.sections.length > 0
          )
        : [];
    } catch {
      return [];
    }
  }

  /** Saves the lists; a full or blocked storage keeps them in memory. */
  private save(): void {
    try {
      this.options.storage?.setItem(this.key, JSON.stringify(this.lists));
    } catch {
      // The lists stay usable for this session.
    }
  }

  /**
   * Finds a list.
   * @param watchlistId List id.
   * @return The stored list.
   * @throws ApiError 404 for an unknown list.
   */
  private find(watchlistId: string): Watchlist {
    const found = this.lists.find(item => item.watchlist_id === watchlistId);
    if (!found) {
      throw refusal(404, 'NOT_FOUND', `unknown watchlist ${watchlistId}`);
    }
    return found;
  }

  /**
   * Stores a change at the next revision.
   * @param previous List as read.
   * @param name New name.
   * @param sections New sections.
   * @return Copy of the stored list.
   * @throws ApiError 422 without sections.
   */
  private store(
    previous: Watchlist,
    name: string,
    sections: WatchlistSection[]
  ): Watchlist {
    const [first, ...rest] = sections;
    if (!first) throw invalid(`a watchlist has 1 to ${MAX_SECTIONS} sections`);
    const changed: Watchlist = {
      ...previous,
      name,
      sections: [first, ...rest],
      revision: previous.revision + 1,
      updated_at_ms: this.now(),
    };
    const index = this.lists.indexOf(previous);
    this.lists[index] = changed;
    this.save();
    return structuredClone(changed);
  }

  /**
   * Lists the lists, oldest first.
   * @return List copies.
   */
  async list(): Promise<WatchlistList> {
    const sorted = [...this.lists].sort(
      (a, b) =>
        a.created_at_ms - b.created_at_ms ||
        a.watchlist_id.localeCompare(b.watchlist_id)
    );
    return {watchlists: structuredClone(sorted), as_of_ms: this.now()};
  }

  /**
   * Creates a list.
   * @param input Name and optional sections.
   * @return The new list.
   */
  async create(input: WatchlistInput): Promise<Watchlist> {
    const name = normalizeWatchlistName(input.name);
    const [first, ...rest] = normalizeWatchlistSections(input.sections ?? [{}]);
    if (!first) throw invalid(`a watchlist has 1 to ${MAX_SECTIONS} sections`);
    if (this.lists.length >= MAX_WATCHLISTS) {
      throw refusal(
        409,
        'CONFLICT',
        `a user keeps at most ${MAX_WATCHLISTS} watchlists`
      );
    }
    const now = this.now();
    const created: Watchlist = {
      watchlist_id: this.newId(),
      name,
      sections: [first, ...rest],
      revision: 1,
      created_at_ms: now,
      updated_at_ms: now,
    };
    this.lists.push(created);
    this.save();
    return structuredClone(created);
  }

  /**
   * Reads a list.
   * @param watchlistId List id.
   * @return Copy of the list.
   */
  async get(watchlistId: string): Promise<Watchlist> {
    return structuredClone(this.find(watchlistId));
  }

  /**
   * Renames a list or replaces its sections.
   * @param watchlistId List id.
   * @param input Name, optional sections and revision.
   * @return The list at the next revision.
   */
  async replace(
    watchlistId: string,
    input: WatchlistInput
  ): Promise<Watchlist> {
    const current = this.find(watchlistId);
    if (input.revision !== undefined && input.revision !== current.revision) {
      throw refusal(
        409,
        'CONFLICT',
        `watchlist ${watchlistId} is at revision ${current.revision}, not ${input.revision}`
      );
    }
    const name = normalizeWatchlistName(input.name);
    const sections = input.sections
      ? normalizeWatchlistSections(input.sections)
      : structuredClone(current.sections);
    return this.store(current, name, sections);
  }

  /**
   * Deletes a list.
   * @param watchlistId List id.
   * @return Completion.
   */
  async remove(watchlistId: string): Promise<void> {
    const current = this.find(watchlistId);
    this.lists.splice(this.lists.indexOf(current), 1);
    this.save();
  }

  /**
   * Appends an instrument; an instrument already held changes nothing.
   * @param watchlistId List id.
   * @param item Instrument and optional section.
   * @return The list.
   */
  async addItem(
    watchlistId: string,
    item: WatchlistItemInput
  ): Promise<Watchlist> {
    if (!INSTRUMENT_ID.test(item.instrument_id)) {
      throw invalid(`instrument_id is not ${INSTRUMENT_EXAMPLE}`);
    }
    const current = this.find(watchlistId);
    const sections = structuredClone(current.sections);
    let target = sections[sections.length - 1];
    if (item.section_id !== undefined) {
      target = sections.find(s => s.section_id === item.section_id);
      if (!target) {
        throw refusal(
          404,
          'NOT_FOUND',
          `watchlist ${watchlistId} has no section ${item.section_id}`
        );
      }
    }
    const held = current.sections.flatMap(s => s.instrument_ids);
    if (held.includes(item.instrument_id) || !target) {
      return structuredClone(current);
    }
    if (held.length >= MAX_INSTRUMENTS) {
      throw invalid(`a watchlist holds at most ${MAX_INSTRUMENTS} instruments`);
    }
    target.instrument_ids.push(item.instrument_id);
    return this.store(current, current.name, sections);
  }

  /**
   * Removes an instrument; one the list does not hold changes nothing.
   * @param watchlistId List id.
   * @param instrumentId Instrument to remove.
   * @return The list.
   */
  async removeItem(
    watchlistId: string,
    instrumentId: string
  ): Promise<Watchlist> {
    const current = this.find(watchlistId);
    if (!current.sections.some(s => s.instrument_ids.includes(instrumentId))) {
      return structuredClone(current);
    }
    const sections = current.sections.map(section => ({
      ...section,
      instrument_ids: section.instrument_ids.filter(id => id !== instrumentId),
    }));
    return this.store(current, current.name, sections);
  }
}
