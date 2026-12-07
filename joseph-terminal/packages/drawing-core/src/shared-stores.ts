/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview One live drawing store per (workspace, instrument), shared
 * by every chart that shows the instrument, and an autosave that merges.
 *
 * Charts of one instrument lease the same `DrawingStore`, so a drawing made
 * or moved on one chart shows on the others at once, and one autosave
 * writes the collection. The autosave never writes the store over what is
 * stored: it applies the store's own changes since the last load or save
 * (added, changed and deleted drawings, by id) to the stored collection,
 * which another window of the same browser may have changed in the
 * meantime. `sync` does the same when the browser reports such a write (a
 * `storage` event), so other windows' edits arrive without a reload.
 */

import type {DrawingDocument, InstrumentId} from '@joseph/contracts';
import type {DrawingRepository} from './persistence';
import {DrawingStore, type DrawingState} from './store';

/** A store lent to one chart. */
export interface DrawingStoreLease {
  /** The instrument's shared store. */
  readonly store: DrawingStore;
  /**
   * Returns the store; the last release saves pending changes and closes
   * it.
   */
  release(): void;
}

/** One open instrument collection. */
interface SharedEntry {
  /** Shared store. */
  store: DrawingStore;
  /** Repository the collection lives in. */
  repository: DrawingRepository;
  /** Instrument of the collection. */
  instrumentId: InstrumentId;
  /** The collection as last read from or written to storage. */
  base: DrawingState;
  /** Open leases. */
  leases: number;
  /** Pending autosave, if any. */
  timer: ReturnType<typeof setTimeout> | null;
  /** Whether the store is being replaced by a merge (not a user change). */
  merging: boolean;
  /** Unsubscribes the autosave from the store. */
  unsubscribe: () => void;
}

/**
 * Returns whether two documents are the same.
 * @param a First document.
 * @param b Second document.
 * @return True when they serialize alike.
 */
function sameDocument(a: DrawingDocument, b: DrawingDocument): boolean {
  return a === b || JSON.stringify(a) === JSON.stringify(b);
}

/**
 * Returns whether two states hold the same drawings and payloads.
 * @param a First state.
 * @param b Second state.
 * @return True when both have the same documents by id, in any order, and
 *     the same opaque payloads.
 */
export function sameDrawingState(a: DrawingState, b: DrawingState): boolean {
  if (a === b) return true;
  if (a.drawings.length !== b.drawings.length) return false;
  const other = new Map(b.drawings.map(d => [d.drawing_id, d]));
  for (const doc of a.drawings) {
    const match = other.get(doc.drawing_id);
    if (!match || !sameDocument(doc, match)) return false;
  }
  return JSON.stringify(a.opaque) === JSON.stringify(b.opaque);
}

/**
 * Merges local edits into a collection someone else changed: the drawings
 * `local` added, changed or deleted since `base` are applied to `remote`;
 * every other drawing comes from `remote`, which also supplies the opaque
 * payloads. A drawing both sides changed keeps the local version.
 * @param base The collection both sides started from.
 * @param local This window's state.
 * @param remote The stored collection now.
 * @return Merged state.
 */
export function mergeDrawingStates(
  base: DrawingState,
  local: DrawingState,
  remote: DrawingState
): DrawingState {
  const before = new Map(base.drawings.map(d => [d.drawing_id, d]));
  const kept = new Set(local.drawings.map(d => d.drawing_id));
  const merged = new Map(remote.drawings.map(d => [d.drawing_id, d]));
  for (const id of before.keys()) {
    if (!kept.has(id)) merged.delete(id);
  }
  for (const doc of local.drawings) {
    const previous = before.get(doc.drawing_id);
    if (!previous || !sameDocument(previous, doc)) {
      merged.set(doc.drawing_id, doc);
    }
  }
  return {drawings: [...merged.values()], opaque: remote.opaque};
}

/** Hands out one shared store per (workspace, instrument) collection. */
export class SharedDrawingStores {
  private readonly entries = new Map<string, SharedEntry>();

  /**
   * Creates the registry.
   * @param delayMs Autosave delay after the latest change, in milliseconds.
   */
  constructor(private readonly delayMs = 300) {}

  /**
   * Lends the instrument's shared store, opening it on the first lease.
   * @param repository Repository of the workspace.
   * @param instrumentId Instrument whose drawings the store holds.
   * @return Lease; release it when the chart stops showing the instrument.
   */
  acquire(
    repository: DrawingRepository,
    instrumentId: InstrumentId
  ): DrawingStoreLease {
    const key = repository.key(instrumentId);
    let entry = this.entries.get(key);
    if (!entry) {
      const base = repository.load(instrumentId);
      const store = new DrawingStore(base);
      const opened: SharedEntry = {
        store,
        repository,
        instrumentId,
        base: store.get(),
        leases: 0,
        timer: null,
        merging: false,
        unsubscribe: () => {},
      };
      opened.unsubscribe = store.subscribe(() => {
        if (opened.merging) return;
        if (opened.timer) clearTimeout(opened.timer);
        opened.timer = setTimeout(() => void this.save(opened), this.delayMs);
      });
      this.entries.set(key, opened);
      entry = opened;
    }
    entry.leases += 1;
    const leased = entry;
    let released = false;
    return {
      store: leased.store,
      release: () => {
        if (released) return;
        released = true;
        leased.leases -= 1;
        if (leased.leases > 0) return;
        if (leased.timer) this.save(leased);
        leased.unsubscribe();
        if (this.entries.get(key) === leased) this.entries.delete(key);
      },
    };
  }

  /**
   * Returns the open shared store of an instrument, if a chart leases it.
   * @param repository Repository of the workspace.
   * @param instrumentId Instrument.
   * @return Store, or undefined.
   */
  get(
    repository: DrawingRepository,
    instrumentId: InstrumentId
  ): DrawingStore | undefined {
    return this.entries.get(repository.key(instrumentId))?.store;
  }

  /**
   * Merges a collection that another window wrote into its open store.
   * @param key Storage key that changed, or null when the storage was
   *     cleared (every open collection is read again).
   */
  sync(key: string | null): void {
    for (const [entryKey, entry] of this.entries) {
      if (key !== null && key !== entryKey) continue;
      const remote = entry.repository.load(entry.instrumentId);
      if (sameDrawingState(remote, entry.base)) continue;
      const local = entry.store.get();
      const merged = mergeDrawingStates(entry.base, local, remote);
      entry.base = remote;
      this.adopt(entry, merged);
    }
  }

  /** Writes every pending autosave now (before an export, say). */
  flush(): void {
    for (const entry of this.entries.values()) {
      if (entry.timer) this.save(entry);
    }
  }

  /**
   * Saves the store's changes onto the stored collection.
   * @param entry Open collection.
   */
  private save(entry: SharedEntry): void {
    if (entry.timer) clearTimeout(entry.timer);
    entry.timer = null;
    const remote = entry.repository.load(entry.instrumentId);
    const merged = mergeDrawingStates(entry.base, entry.store.get(), remote);
    entry.repository.save(entry.instrumentId, merged);
    entry.base = merged;
    this.adopt(entry, merged);
  }

  /**
   * Shows a merged state in the store without scheduling another save.
   * @param entry Open collection.
   * @param merged Merged state.
   */
  private adopt(entry: SharedEntry, merged: DrawingState): void {
    if (sameDrawingState(merged, entry.store.get())) return;
    entry.merging = true;
    try {
      entry.store.replace(merged);
    } finally {
      entry.merging = false;
    }
  }
}
