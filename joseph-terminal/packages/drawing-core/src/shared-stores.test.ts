/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Shared per-instrument drawing stores: live sharing between
 * charts, merging autosave, and other windows' writes.
 */

import type {DrawingDocument} from '@joseph/contracts';
import {afterEach, beforeEach, describe, expect, it, vi} from 'vitest';
import {DrawingRepository, type DrawingStorage} from './persistence';
import {SharedDrawingStores, mergeDrawingStates} from './shared-stores';
import {createCommand} from './store';

const BTC = 'mock:perp:BTCUSD';
const ETH = 'mock:perp:ETHUSD';

/**
 * Builds a valid drawing document.
 * @param id Drawing id.
 * @param extra Overrides.
 * @return Document.
 */
function doc(
  id: string,
  extra: Partial<DrawingDocument> = {}
): DrawingDocument {
  return {
    schema_version: 1,
    drawing_id: id,
    tool_id: 'trendline',
    tool_version: 1,
    instrument_id: BTC,
    timeframe: null,
    anchors: [
      {time_ms: 1_000, price: '100'},
      {time_ms: 2_000, price: '110'},
    ],
    style: {color: '#e66fd2', line_width: 1, line_style: 'solid'},
    text: null,
    props: {},
    locked: false,
    visible: true,
    z_index: 0,
    created_at_ms: 1,
    updated_at_ms: 1,
    ...extra,
  };
}

/**
 * In-memory storage standing in for one browser's local storage.
 * @return Storage port.
 */
function memoryStorage(): DrawingStorage {
  const map = new Map<string, string>();
  return {
    getItem: key => map.get(key) ?? null,
    setItem: (key, value) => void map.set(key, value),
  };
}

/**
 * Returns the stored drawing ids of an instrument.
 * @param repo Repository.
 * @param instrumentId Instrument.
 * @return Ids, sorted.
 */
function storedIds(repo: DrawingRepository, instrumentId: string): string[] {
  return repo
    .load(instrumentId)
    .drawings.map(d => d.drawing_id)
    .sort();
}

beforeEach(() => void vi.useFakeTimers());
afterEach(() => void vi.useRealTimers());

describe('shared drawing stores', () => {
  it('gives two charts of one instrument the same live store', () => {
    const repo = new DrawingRepository(memoryStorage(), 'ws');
    const stores = new SharedDrawingStores();
    const left = stores.acquire(repo, BTC);
    const right = stores.acquire(repo, BTC);
    const other = stores.acquire(repo, ETH);
    expect(left.store).toBe(right.store);
    expect(other.store).not.toBe(left.store);
    const seen: string[][] = [];
    right.store.subscribe(
      s => void seen.push(s.drawings.map(d => d.drawing_id))
    );
    left.store.execute(createCommand(doc('a')));
    expect(seen).toEqual([['a']]);
  });

  it('keeps both charts edits instead of the last autosave', () => {
    const repo = new DrawingRepository(memoryStorage(), 'ws');
    const stores = new SharedDrawingStores();
    const left = stores.acquire(repo, BTC);
    const right = stores.acquire(repo, BTC);
    left.store.execute(createCommand(doc('a')));
    vi.advanceTimersByTime(100);
    right.store.execute(createCommand(doc('b')));
    left.release();
    vi.advanceTimersByTime(300);
    expect(storedIds(repo, BTC)).toEqual(['a', 'b']);
    right.store.execute(createCommand(doc('c')));
    right.release();
    expect(storedIds(repo, BTC)).toEqual(['a', 'b', 'c']);
  });

  it('merges another window instead of overwriting it', () => {
    const storage = memoryStorage();
    const here = new DrawingRepository(storage, 'ws');
    const there = new DrawingRepository(storage, 'ws');
    here.save(BTC, {drawings: [doc('a'), doc('b')], opaque: []});
    const stores = new SharedDrawingStores();
    const lease = stores.acquire(here, BTC);
    // The other window adds `c` and moves `a`.
    const moved = doc('a', {anchors: [{time_ms: 5, price: '1'}]});
    there.save(BTC, {drawings: [moved, doc('b'), doc('c')], opaque: []});
    // This window deletes `b` before its autosave runs.
    const before = lease.store.find('b');
    expect(before).toBeDefined();
    if (before) lease.store.remove('b');
    vi.advanceTimersByTime(1_000);
    expect(storedIds(here, BTC)).toEqual(['a', 'c']);
    expect(here.load(BTC).drawings.find(d => d.drawing_id === 'a')).toEqual(
      moved
    );
    expect(
      lease.store
        .get()
        .drawings.map(d => d.drawing_id)
        .sort()
    ).toEqual(['a', 'c']);
    lease.release();
  });

  it('shows other windows writes when the browser reports them', () => {
    const storage = memoryStorage();
    const here = new DrawingRepository(storage, 'ws');
    const there = new DrawingRepository(storage, 'ws');
    const stores = new SharedDrawingStores();
    const lease = stores.acquire(here, BTC);
    lease.store.execute(createCommand(doc('mine')));
    there.save(BTC, {drawings: [doc('theirs')], opaque: []});
    stores.sync(here.key(BTC));
    expect(
      lease.store
        .get()
        .drawings.map(d => d.drawing_id)
        .sort()
    ).toEqual(['mine', 'theirs']);
    // Undo still applies to this window's own drawing.
    expect(lease.store.undo()).toBe(true);
    expect(lease.store.get().drawings.map(d => d.drawing_id)).toEqual([
      'theirs',
    ]);
    lease.release();
    expect(storedIds(here, BTC)).toEqual(['theirs']);
  });

  it('flushes pending saves on demand', () => {
    const repo = new DrawingRepository(memoryStorage(), 'ws');
    const stores = new SharedDrawingStores();
    const lease = stores.acquire(repo, BTC);
    lease.store.execute(createCommand(doc('a')));
    expect(storedIds(repo, BTC)).toEqual([]);
    stores.flush();
    expect(storedIds(repo, BTC)).toEqual(['a']);
    expect(stores.get(repo, BTC)).toBe(lease.store);
    lease.release();
    expect(stores.get(repo, BTC)).toBeUndefined();
  });
});

describe('mergeDrawingStates', () => {
  it('applies local adds, edits and deletes to the remote collection', () => {
    const base = {drawings: [doc('a'), doc('b'), doc('c')], opaque: []};
    const edited = doc('b', {text: 'local'});
    const local = {drawings: [doc('a'), edited, doc('d')], opaque: []};
    const remote = {
      drawings: [doc('a', {text: 'remote'}), doc('b'), doc('c'), doc('e')],
      opaque: ['kept'],
    };
    const merged = mergeDrawingStates(base, local, remote);
    expect(merged.drawings.map(d => d.drawing_id)).toEqual([
      'a',
      'b',
      'e',
      'd',
    ]);
    expect(merged.drawings[0]?.text).toBe('remote');
    expect(merged.drawings[1]).toEqual(edited);
    expect(merged.opaque).toEqual(['kept']);
  });
});
