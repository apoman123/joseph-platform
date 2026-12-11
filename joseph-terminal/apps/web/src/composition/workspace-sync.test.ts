/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The workspace set saver: browser copy, the engine's copy
 * per user, which one wins at start, and engines without the route.
 */

import {
  ApiError,
  type WorkspaceSet,
  type WorkspaceSetClient,
  type WorkspaceSetRecord,
} from '@joseph/contracts';
import {MemoryStorage} from '@joseph/feature-registry';
import {DemoWorkspaceSetClient} from '@joseph/mock-provider';
import {
  WorkspaceRepository,
  WorkspaceSetRepository,
  createDefaultWorkspace,
  createWorkspaceSet,
} from '@joseph/terminal-shell';
import {afterEach, beforeEach, describe, expect, it, vi} from 'vitest';
import {createWorkspaceSync, type WorkspaceSyncOptions} from './workspace-sync';

/**
 * Creates a set of one workspace.
 * @param id Workspace id.
 * @param name Name.
 * @return Set.
 */
function setOf(id: string, name = id): WorkspaceSet {
  return createWorkspaceSet(
    {
      ...createDefaultWorkspace({
        workspaceId: id,
        instrumentId: 'mock:perp:BTCUSD',
        timeframe: '5m',
        nowMs: 1,
      }),
      name,
    },
    1
  );
}

/**
 * Creates a saver around a current set.
 * @param client Engine client.
 * @param initial Revision and dirty flag of the browser copy.
 * @param overrides Other options.
 * @return Saver, the shown set holder, adopted sets and the repository.
 */
function setup(
  client: WorkspaceSetClient | null,
  initial = {revision: 0, dirty: true},
  overrides: Partial<WorkspaceSyncOptions> = {}
) {
  const storage = new MemoryStorage();
  const repository = new WorkspaceSetRepository(
    storage,
    new WorkspaceRepository(storage)
  );
  const shown = {set: setOf('local')};
  const adopted: WorkspaceSet[] = [];
  const errors: string[] = [];
  const sync = createWorkspaceSync({
    client,
    repository,
    initial,
    current: () => shown.set,
    adopt: set => {
      adopted.push(set);
      shown.set = set;
    },
    onError: message => void errors.push(message),
    ...overrides,
  });
  return {sync, shown, adopted, errors, repository};
}

/**
 * Returns a client failing every call with an HTTP status.
 * @param status Status code.
 * @return Client.
 */
function failing(status: number): WorkspaceSetClient {
  const error = new ApiError(status, {
    code: 'NOT_FOUND',
    message: 'nope',
    trace_id: 't',
    retryable: false,
    field_errors: [],
  });
  return {
    load: () => Promise.reject(error),
    save: () => Promise.reject(error),
  };
}

beforeEach(() => {
  vi.useFakeTimers();
});

afterEach(() => {
  vi.useRealTimers();
});

describe('workspace set saver', () => {
  it('saves a first set to an empty engine at start', async () => {
    const client = new DemoWorkspaceSetClient(() => 50);
    const {sync, repository} = setup(client);
    await sync.start();
    const record = await client.load();
    expect(record.revision).toBe(1);
    expect(record.updated_at_ms).toBe(50);
    expect(
      (record.workspace_set as WorkspaceSet).workspaces[0]?.workspace_id
    ).toBe('local');
    expect(sync.status()).toEqual({revision: 1, dirty: false, server: true});
    expect(repository.load(1)?.revision).toBe(1);
  });

  it('shows the engine set saved from another device', async () => {
    const client = new DemoWorkspaceSetClient();
    await client.save(setOf('remote', 'From laptop'));
    await client.save(setOf('remote', 'From laptop'));
    const {sync, shown, adopted, repository} = setup(client, {
      revision: 1,
      dirty: true,
    });
    await sync.start();
    expect(adopted).toHaveLength(1);
    expect(shown.set.workspaces[0]?.name).toBe('From laptop');
    expect(sync.status()).toEqual({revision: 2, dirty: false, server: true});
    expect(repository.load(1)?.set.workspaces[0]?.workspace_id).toBe('remote');
  });

  it('keeps the browser set when it is the engine revision', async () => {
    const client = new DemoWorkspaceSetClient();
    await client.save(setOf('local'));
    const save = vi.spyOn(client, 'save');
    const {sync, adopted} = setup(client, {revision: 1, dirty: false});
    await sync.start();
    expect(adopted).toEqual([]);
    expect(save).not.toHaveBeenCalled();
    // Unsaved local changes of the same revision go up.
    const dirty = setup(client, {revision: 1, dirty: true});
    await dirty.sync.start();
    expect(save).toHaveBeenCalledTimes(1);
  });

  it('saves changes locally at once and on the engine after a pause', async () => {
    const client = new DemoWorkspaceSetClient();
    const save = vi.spyOn(client, 'save');
    const {sync, shown, repository} = setup(client, {
      revision: 0,
      dirty: false,
    });
    await sync.start();
    expect(save).toHaveBeenCalledTimes(1);
    shown.set = setOf('local', 'Renamed');
    sync.changed();
    shown.set = setOf('local', 'Renamed again');
    sync.changed();
    await vi.advanceTimersByTimeAsync(400);
    expect(repository.load(1)?.set.workspaces[0]?.name).toBe('Renamed again');
    expect(repository.load(1)?.dirty).toBe(true);
    expect(save).toHaveBeenCalledTimes(1);
    await vi.advanceTimersByTimeAsync(600);
    expect(save).toHaveBeenCalledTimes(2);
    expect(sync.status()).toEqual({revision: 2, dirty: false, server: true});
    expect(repository.load(1)?.dirty).toBe(false);
  });

  it('flushes a pending save', async () => {
    const client = new DemoWorkspaceSetClient();
    const {sync, shown} = setup(client, {revision: 0, dirty: false});
    await sync.start();
    shown.set = setOf('local', 'Before unload');
    sync.changed();
    await sync.flush();
    const record: WorkspaceSetRecord = await client.load();
    expect((record.workspace_set as WorkspaceSet).workspaces[0]?.name).toBe(
      'Before unload'
    );
  });

  it('stays in the browser with an engine that lacks the route', async () => {
    for (const status of [401, 403, 404, 405]) {
      const {sync, errors} = setup(failing(status));
      await sync.start();
      expect(sync.status().server).toBe(false);
      sync.changed();
      await vi.advanceTimersByTimeAsync(2000);
      expect(errors).toEqual([]);
    }
  });

  it('reports other failures once and retries with the next change', async () => {
    const client = new DemoWorkspaceSetClient();
    const save = vi
      .spyOn(client, 'save')
      .mockRejectedValueOnce(new Error('offline'));
    const {sync, errors} = setup(client);
    await sync.start();
    expect(errors).toHaveLength(1);
    expect(sync.status().dirty).toBe(true);
    sync.changed();
    await vi.advanceTimersByTimeAsync(1000);
    expect(save).toHaveBeenCalledTimes(2);
    expect(sync.status()).toMatchObject({dirty: false, revision: 1});
    expect(errors).toHaveLength(1);
  });

  it('never overwrites a set from a newer Terminal', async () => {
    const client = new DemoWorkspaceSetClient();
    vi.spyOn(client, 'load').mockResolvedValue({
      workspace_set: {schema_version: 9, workspaces: []},
      revision: 3,
      updated_at_ms: 1,
    });
    const save = vi.spyOn(client, 'save');
    const {sync, errors, adopted} = setup(client);
    await sync.start();
    expect(adopted).toEqual([]);
    expect(errors[0]).toMatch(/newer Joseph version/);
    sync.changed();
    await vi.advanceTimersByTimeAsync(2000);
    expect(save).not.toHaveBeenCalled();
  });

  it('keeps the set in the browser without a client', async () => {
    const {sync, shown, repository} = setup(null);
    await sync.start();
    shown.set = setOf('local', 'Offline');
    sync.changed();
    await vi.advanceTimersByTimeAsync(400);
    expect(repository.load(1)?.set.workspaces[0]?.name).toBe('Offline');
    expect(sync.status().server).toBe(false);
  });
});
