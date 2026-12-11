/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The workspace set reducer (new, duplicate, close, reopen,
 * switch, rename, move), reading saved sets and adopting the single
 * workspace saved before sets existed.
 */

import {readFileSync, readdirSync} from 'node:fs';
import {join} from 'node:path';
import Ajv2020 from 'ajv/dist/2020';
import addFormats from 'ajv-formats';
import type {WorkspaceDocument, WorkspaceSet} from '@joseph/contracts';
import {describe, expect, it} from 'vitest';
import {WorkspaceRepository} from './persistence';
import {createDefaultWorkspace} from './workspace';
import {
  MAX_CLOSED_WORKSPACES,
  MAX_WORKSPACES,
  WORKSPACE_SET_KEY,
  WorkspaceSetRepository,
  activeWorkspace,
  cleanWorkspaceName,
  createWorkspaceSet,
  readWorkspaceSet,
  workspaceSetReducer,
  type WorkspaceSetAction,
  type WorkspaceSetState,
} from './workspace-set';

const SCHEMA_DIR = join(__dirname, '..', '..', 'contracts', 'schemas');

/**
 * Creates a workspace document.
 * @param id Workspace id.
 * @param name Name.
 * @return Document.
 */
function doc(id: string, name = id): WorkspaceDocument {
  return {
    ...createDefaultWorkspace({
      workspaceId: id,
      instrumentId: 'mock:perp:BTCUSD',
      timeframe: '5m',
      nowMs: 1,
    }),
    name,
  };
}

/**
 * Creates a state with workspaces `ids`, the first shown.
 * @param ids Workspace ids.
 * @return State.
 * @throws `Error` when no id is given.
 */
function stateOf(...ids: string[]): WorkspaceSetState {
  const [first, ...rest] = ids.map(id => doc(id));
  if (!first) throw new Error('needs a workspace');
  const set = createWorkspaceSet(first, 1);
  return {set: {...set, workspaces: [first, ...rest]}, closed: []};
}

/**
 * Applies actions in order.
 * @param state Start.
 * @param actions Actions.
 * @return End state.
 */
function run(
  state: WorkspaceSetState,
  ...actions: WorkspaceSetAction[]
): WorkspaceSetState {
  return actions.reduce(
    (current, action, i) => workspaceSetReducer(current, action, 100 + i),
    state
  );
}

/**
 * Lists the ids in tab order.
 * @param state State.
 * @return Ids.
 */
function ids(state: WorkspaceSetState): string[] {
  return state.set.workspaces.map(w => w.workspace_id);
}

describe('workspace set reducer', () => {
  it('opens a new workspace at the end with the shown chart and shows it', () => {
    let state = stateOf('a', 'b');
    state = run(state, {type: 'new', workspaceId: 'c'});
    expect(ids(state)).toEqual(['a', 'b', 'c']);
    expect(state.set.active_workspace_id).toBe('c');
    const created = activeWorkspace(state.set);
    expect(created.name).toBe('Workspace 1');
    expect(created.charts).toHaveLength(1);
    expect(created.charts[0]?.instrument_id).toBe('mock:perp:BTCUSD');
    expect(state.set.updated_at_ms).toBe(100);
    // A taken id changes nothing.
    expect(run(state, {type: 'new', workspaceId: 'a'})).toBe(state);
  });

  it('duplicates a workspace right after it, deep-copied', () => {
    const state = run(stateOf('a', 'b'), {
      type: 'duplicate',
      workspaceId: 'a',
      newId: 'a2',
    });
    expect(ids(state)).toEqual(['a', 'a2', 'b']);
    expect(state.set.active_workspace_id).toBe('a2');
    const copy = activeWorkspace(state.set);
    expect(copy.name).toBe('a copy');
    expect(copy.charts).toEqual(state.set.workspaces[0]?.charts);
    expect(copy.charts).not.toBe(state.set.workspaces[0]?.charts);
  });

  it('closes a workspace, shows its right neighbour, never the last', () => {
    let state = run(stateOf('a', 'b', 'c'), {
      type: 'activate',
      workspaceId: 'b',
    });
    state = run(state, {type: 'close', workspaceId: 'b'});
    expect(ids(state)).toEqual(['a', 'c']);
    expect(state.set.active_workspace_id).toBe('c');
    state = run(state, {type: 'close', workspaceId: 'c'});
    expect(state.set.active_workspace_id).toBe('a');
    expect(run(state, {type: 'close', workspaceId: 'a'})).toBe(state);
  });

  it('reopens closed workspaces where they were, newest first', () => {
    let state = run(
      stateOf('a', 'b', 'c'),
      {type: 'close', workspaceId: 'b'},
      {type: 'close', workspaceId: 'a'}
    );
    expect(ids(state)).toEqual(['c']);
    state = run(state, {type: 'reopen'});
    expect(ids(state)).toEqual(['a', 'c']);
    expect(state.set.active_workspace_id).toBe('a');
    state = run(state, {type: 'reopen'});
    expect(ids(state)).toEqual(['a', 'b', 'c']);
    expect(run(state, {type: 'reopen'})).toBe(state);
  });

  it(`keeps the ${MAX_CLOSED_WORKSPACES} most recently closed`, () => {
    let state = stateOf('keep');
    for (let i = 0; i < MAX_CLOSED_WORKSPACES + 2; i += 1) {
      state = run(
        state,
        {type: 'new', workspaceId: `w${i}`},
        {type: 'close', workspaceId: `w${i}`}
      );
    }
    expect(state.closed).toHaveLength(MAX_CLOSED_WORKSPACES);
    expect(state.closed[0]?.workspace.workspace_id).toBe('w2');
  });

  it('closes the others and reopens them in place', () => {
    let state = run(stateOf('a', 'b', 'c', 'd'), {
      type: 'closeOthers',
      workspaceId: 'b',
    });
    expect(ids(state)).toEqual(['b']);
    expect(state.set.active_workspace_id).toBe('b');
    state = run(state, {type: 'reopen'}, {type: 'reopen'}, {type: 'reopen'});
    expect(ids(state)).toEqual(['a', 'b', 'c', 'd']);
  });

  it('steps round the row and selects by number', () => {
    const state = stateOf('a', 'b', 'c');
    expect(run(state, {type: 'step', by: 1}).set.active_workspace_id).toBe('b');
    expect(run(state, {type: 'step', by: -1}).set.active_workspace_id).toBe(
      'c'
    );
    expect(
      run(state, {type: 'select', number: 3}).set.active_workspace_id
    ).toBe('c');
    expect(run(state, {type: 'select', number: 4})).toBe(state);
    expect(run(state, {type: 'select', number: 1})).toBe(state);
    expect(
      run(stateOf('a'), {type: 'step', by: 1}).set.workspaces
    ).toHaveLength(1);
  });

  it('renames with a trimmed name of at most 40 characters', () => {
    const state = run(stateOf('a'), {
      type: 'rename',
      workspaceId: 'a',
      name: `  ${'x'.repeat(50)}  `,
    });
    expect(activeWorkspace(state.set).name).toBe('x'.repeat(40));
    expect(run(state, {type: 'rename', workspaceId: 'a', name: '  '})).toBe(
      state
    );
    expect(cleanWorkspaceName(' Crypto ')).toBe('Crypto');
  });

  it('moves a workspace and keeps the shown one', () => {
    const state = run(
      stateOf('a', 'b', 'c'),
      {type: 'activate', workspaceId: 'b'},
      {type: 'move', from: 0, to: 2}
    );
    expect(ids(state)).toEqual(['b', 'c', 'a']);
    expect(state.set.active_workspace_id).toBe('b');
    expect(run(state, {type: 'move', from: 0, to: 3})).toBe(state);
    expect(run(state, {type: 'move', from: 1, to: 1})).toBe(state);
  });

  it('updates the shown document and refuses a full set', () => {
    let state = stateOf('a');
    const changed = {...doc('a'), layout: '4' as const};
    state = run(state, {type: 'update', workspace: changed});
    expect(activeWorkspace(state.set)).toBe(changed);
    expect(run(state, {type: 'update', workspace: changed})).toBe(state);
    expect(run(state, {type: 'update', workspace: doc('zz')})).toBe(state);
    for (let i = 1; i < MAX_WORKSPACES; i += 1) {
      state = run(state, {type: 'new', workspaceId: `w${i}`});
    }
    expect(state.set.workspaces).toHaveLength(MAX_WORKSPACES);
    expect(run(state, {type: 'new', workspaceId: 'over'})).toBe(state);
  });

  it('replaces the set and keeps its time', () => {
    const next: WorkspaceSet = {...stateOf('x').set, updated_at_ms: 7};
    const state = run(stateOf('a'), {type: 'replace', set: next});
    expect(state.set).toBe(next);
  });
});

describe('reading workspace sets', () => {
  it('matches the contract schema', () => {
    const ajv = new Ajv2020({allErrors: true, strict: false});
    addFormats(ajv);
    for (const file of readdirSync(SCHEMA_DIR)) {
      ajv.addSchema(
        JSON.parse(readFileSync(join(SCHEMA_DIR, file), 'utf8')) as object
      );
    }
    const validate = ajv.getSchema(
      'https://schemas.joseph.local/v1/workspace.schema.json#/$defs/WorkspaceSet'
    );
    expect(validate).toBeDefined();
    const set = run(stateOf('a'), {type: 'new', workspaceId: 'b'}).set;
    expect(validate?.(JSON.parse(JSON.stringify(set)))).toBe(true);
  });

  it('migrates documents, drops broken and repeated ones', () => {
    const v1 = {
      schema_version: 1,
      workspace_id: 'old',
      name: 'Old',
      layout: '1',
      sync: {
        crosshair: true,
        instrument: false,
        timeframe: false,
        viewport: false,
      },
      active_chart_id: 'chart-1',
      charts: [
        {
          chart_id: 'chart-1',
          instrument_id: 'mock:perp:BTCUSD',
          timeframe: '5m',
          chart_type: 'candles',
          price_scale: 'linear',
          show_volume: true,
          layers: [],
          link_group: null,
          feed_mode: 'AUTO',
          visible_range: null,
        },
      ],
      updated_at_ms: 1,
    };
    const result = readWorkspaceSet(
      {
        schema_version: 1,
        active_workspace_id: 'gone',
        workspaces: [v1, {broken: true}, doc('b'), doc('b', 'again')],
        updated_at_ms: 9,
      },
      50
    );
    expect(result.ok).toBe(true);
    if (!result.ok) return;
    expect(result.set.workspaces.map(w => w.workspace_id)).toEqual([
      'old',
      'b',
    ]);
    expect(result.set.workspaces[0]?.schema_version).toBe(3);
    expect(result.set.active_workspace_id).toBe('old');
    expect(result.set.updated_at_ms).toBe(9);
  });

  it('refuses sets it cannot read', () => {
    expect(readWorkspaceSet(null, 1).ok).toBe(false);
    expect(
      readWorkspaceSet({schema_version: 2, workspaces: [doc('a')]}, 1)
    ).toEqual({
      ok: false,
      error: expect.stringMatching(/newer Joseph version/) as unknown,
    });
    expect(readWorkspaceSet({schema_version: 1, workspaces: []}, 1).ok).toBe(
      false
    );
    expect(readWorkspaceSet({schema_version: 1}, 1).ok).toBe(false);
  });
});

describe('WorkspaceSetRepository', () => {
  /**
   * Creates storage backed by a map.
   * @return Storage and its map.
   */
  function memory() {
    const map = new Map<string, string>();
    return {
      map,
      storage: {
        getItem: (key: string) => map.get(key) ?? null,
        setItem: (key: string, value: string) => void map.set(key, value),
      },
    };
  }

  it('adopts the single workspace saved before sets', () => {
    const {storage} = memory();
    const legacy = new WorkspaceRepository(storage);
    legacy.save({...doc('default', 'My workspace'), layout: '2h'});
    const repository = new WorkspaceSetRepository(storage, legacy);
    const stored = repository.load(5);
    expect(stored?.revision).toBe(0);
    expect(stored?.dirty).toBe(true);
    expect(stored?.set.workspaces).toHaveLength(1);
    expect(stored?.set.workspaces[0]?.layout).toBe('2h');
  });

  it('saves and loads a set with its sync state', () => {
    const {storage, map} = memory();
    const repository = new WorkspaceSetRepository(
      storage,
      new WorkspaceRepository(storage)
    );
    expect(repository.load(1)).toBeNull();
    const set = run(stateOf('a'), {type: 'new', workspaceId: 'b'}).set;
    repository.save({set, revision: 4, dirty: false});
    expect(map.has(WORKSPACE_SET_KEY)).toBe(true);
    const loaded = repository.load(1);
    expect(loaded?.revision).toBe(4);
    expect(loaded?.dirty).toBe(false);
    expect(loaded?.set.workspaces.map(w => w.workspace_id)).toEqual(['a', 'b']);
    expect(loaded?.set.active_workspace_id).toBe('b');
    map.set(WORKSPACE_SET_KEY, '{not json');
    expect(repository.load(1)).toBeNull();
  });
});
