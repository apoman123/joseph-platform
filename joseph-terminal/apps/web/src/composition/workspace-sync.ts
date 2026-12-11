/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Keeps the workspace set saved in the browser and, per
 * user, on the Market engine (`/v1/terminal/workspaces`).
 *
 * The browser copy is written shortly after every change, so the Terminal
 * opens at once with the last set. At start the engine's set is read: when
 * its revision differs from the one this browser last synced with, another
 * device saved since and the engine's set is shown (it wins over unsaved
 * local changes); otherwise local changes not yet saved go up. Later
 * changes go up after a quiet second. An engine without the route (404,
 * 405), a caller it does not accept (401, 403) or a saved set this version
 * cannot read (from a newer Terminal) leaves the set in the browser only;
 * other failures are retried with the next change.
 */

import {
  ApiError,
  type WorkspaceSet,
  type WorkspaceSetClient,
} from '@joseph/contracts';
import {
  readWorkspaceSet,
  type StoredWorkspaceSet,
  type WorkspaceSetRepository,
} from '@joseph/terminal-shell';

/** Quiet time before the browser copy is written. */
const LOCAL_DELAY_MS = 400;

/** Quiet time before a change goes to the engine. */
const SERVER_DELAY_MS = 1000;

/** Status codes that turn the engine copy off for this page. */
const UNSUPPORTED = new Set([401, 403, 404, 405]);

/** Where the set is saved. */
export interface WorkspaceSyncOptions {
  /** Engine storage, or null to keep the set in the browser only. */
  client: WorkspaceSetClient | null;
  /** Browser storage. */
  repository: WorkspaceSetRepository;
  /** Server revision and dirty flag the browser copy was loaded with. */
  initial: Pick<StoredWorkspaceSet, 'revision' | 'dirty'>;
  /** Returns the set shown now. */
  current: () => WorkspaceSet;
  /**
   * Shows a set read from the engine.
   * @param set Validated set.
   */
  adopt: (set: WorkspaceSet) => void;
  /** Clock (UTC epoch ms) for migrations. */
  now?: () => number;
  /**
   * Reports a save that failed for a reason other than an unsupported
   * engine (shown once per page).
   * @param message Text for the user.
   */
  onError?: (message: string) => void;
}

/** The saver. */
export interface WorkspaceSync {
  /**
   * Reads the engine's set and settles which one is shown.
   * @return Resolves when done (never rejects).
   */
  start(): Promise<void>;
  /** Notes a change of the set: saves it locally, then on the engine. */
  changed(): void;
  /**
   * Writes the browser copy now and sends a pending engine save.
   * @return Resolves when the engine save (if any) settles.
   */
  flush(): Promise<void>;
  /** Stops the timers. */
  dispose(): void;
  /**
   * Returns the sync state.
   * @return Revision last synced, whether changes are unsaved, and
   *     whether the engine copy is in use.
   */
  status(): {revision: number; dirty: boolean; server: boolean};
}

/**
 * Creates the workspace set saver.
 * @param options Storage, clients and callbacks.
 * @return Saver; call `start` once the Terminal shows.
 */
export function createWorkspaceSync(
  options: WorkspaceSyncOptions
): WorkspaceSync {
  const now = options.now ?? Date.now;
  let revision = options.initial.revision;
  let dirty = options.initial.dirty;
  let server = options.client !== null;
  let started = false;
  let reported = false;
  let localTimer: ReturnType<typeof setTimeout> | null = null;
  let serverTimer: ReturnType<typeof setTimeout> | null = null;
  let inflight: Promise<void> | null = null;

  const saveLocal = () => {
    if (localTimer) clearTimeout(localTimer);
    localTimer = null;
    options.repository.save({set: options.current(), revision, dirty});
  };

  const failed = (error: unknown) => {
    if (error instanceof ApiError && UNSUPPORTED.has(error.status)) {
      server = false;
      return;
    }
    if (!reported) {
      reported = true;
      options.onError?.(
        'Your workspaces could not be saved to your account; they are kept in this browser and saved again with the next change.'
      );
    }
  };

  const push = async (): Promise<void> => {
    if (serverTimer) clearTimeout(serverTimer);
    serverTimer = null;
    if (!server || !started || !options.client || !dirty) return;
    const set = options.current();
    try {
      const record = await options.client.save(set);
      revision = record.revision;
      // A change made while the save was on its way stays unsaved.
      dirty = options.current() !== set;
      saveLocal();
      if (dirty) schedulePush();
    } catch (error) {
      failed(error);
    }
  };

  const schedulePush = () => {
    if (!server || !started) return;
    if (serverTimer) clearTimeout(serverTimer);
    serverTimer = setTimeout(() => {
      inflight = push().finally(() => {
        inflight = null;
      });
    }, SERVER_DELAY_MS);
  };

  return {
    async start() {
      if (started) return;
      started = true;
      const client = options.client;
      if (!client) return;
      try {
        const record = await client.load();
        if (record.workspace_set !== null && record.revision !== revision) {
          const parsed = readWorkspaceSet(record.workspace_set, now());
          if (!parsed.ok) {
            // Never overwrite a set this version cannot read (it may come
            // from a newer Terminal): keep this browser's copy only.
            server = false;
            reported = true;
            options.onError?.(
              `Your saved workspaces could not be read (${parsed.error}); this browser keeps its own until the Terminal is updated.`
            );
            return;
          }
          revision = record.revision;
          dirty = false;
          options.adopt(parsed.set);
          saveLocal();
          return;
        }
        if (record.workspace_set === null || dirty) {
          dirty = true;
          await push();
        }
      } catch (error) {
        failed(error);
      }
    },
    changed() {
      dirty = true;
      if (localTimer) clearTimeout(localTimer);
      localTimer = setTimeout(saveLocal, LOCAL_DELAY_MS);
      schedulePush();
    },
    async flush() {
      if (localTimer) saveLocal();
      if (serverTimer) await push();
      await inflight;
    },
    dispose() {
      if (localTimer) clearTimeout(localTimer);
      if (serverTimer) clearTimeout(serverTimer);
      localTimer = null;
      serverTimer = null;
    },
    status() {
      return {revision, dirty, server};
    },
  };
}
