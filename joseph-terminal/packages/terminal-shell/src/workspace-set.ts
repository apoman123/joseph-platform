/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Workspace sets: the row of workspace tabs above the top
 * bar. Each tab is its own `WorkspaceDocument` (charts with their symbol,
 * interval and indicators, grid layout, sync and panel state); only the
 * active one is shown and loads data.
 *
 * The pure reducer follows the Rust shell's reference
 * (`crates/terminal-app/src/workspace.rs`) and OpenTern's workspace row: a
 * new workspace goes at the end of the row, a duplicate right after its
 * source, closing never removes the last one and shows the right
 * neighbour (else the left one), and the ten most recently closed can be
 * reopened where they were. Drawings are not part of a workspace: they
 * belong to the instrument and show in every workspace that charts it.
 *
 * Sets are saved per browser (`WorkspaceSetRepository`, which also adopts
 * the single workspace saved before sets existed) and per user on the
 * Market engine (`GET`/`PUT /v1/terminal/workspaces`, see
 * `WorkspaceSetRecord`). The stored set has its own `schema_version` (1);
 * each document in it keeps the workspace document schema and is
 * migrated on read like any other.
 */

import type {
  ChartSettings,
  InstrumentId,
  Timeframe,
  WorkspaceDocument,
  WorkspaceSet,
} from '@joseph/contracts';
import {translate} from '@joseph/i18n';
import {
  readWorkspaceDocument,
  type WorkspaceRepository,
  type WorkspaceStorage,
} from './persistence';
import {
  activeChart,
  asCharts,
  createDefaultWorkspace,
  withChartSettings,
} from './workspace';

/** Version of the stored set format (`WorkspaceSet.schema_version`). */
export const WORKSPACE_SET_VERSION = 1;

/** Most workspaces in a set (contract and server limit). */
export const MAX_WORKSPACES = 50;

/** Longest workspace name, in characters (as in the Rust shell). */
export const MAX_WORKSPACE_NAME = 40;

/** Most closed workspaces kept for reopening (newest last). */
export const MAX_CLOSED_WORKSPACES = 10;

/** Workspaces the `Alt 1…9` shortcuts reach. */
export const NUMBERED_WORKSPACES = 9;

/** A closed workspace and the position it had. */
export interface ClosedWorkspace {
  /** Index in the row when it was closed. */
  index: number;
  /** The workspace as it was. */
  workspace: WorkspaceDocument;
}

/** A set and the workspaces closed in this session (not saved). */
export interface WorkspaceSetState {
  /** The saved set. */
  set: WorkspaceSet;
  /** Closed workspaces, most recent last. */
  closed: readonly ClosedWorkspace[];
}

/** Changes to a workspace set. */
export type WorkspaceSetAction =
  | {
      /**
       * Appends a new workspace and shows it: one chart of the given
       * instrument and interval (by default the shown chart's).
       */
      type: 'new';
      /** Unused workspace id. */
      workspaceId: string;
      /** Instrument of the new chart. */
      instrumentId?: InstrumentId;
      /** Interval of the new chart. */
      timeframe?: Timeframe;
    }
  | {
      /** Inserts a copy of a workspace right after it and shows the copy. */
      type: 'duplicate';
      /** Workspace copied. */
      workspaceId: string;
      /** Unused id of the copy. */
      newId: string;
    }
  | {
      /** Closes a workspace; the last one stays. */
      type: 'close';
      /** Workspace closed. */
      workspaceId: string;
    }
  | {
      /** Closes every workspace but one and shows it. */
      type: 'closeOthers';
      /** Workspace kept. */
      workspaceId: string;
    }
  | {type: 'reopen'}
  | {type: 'activate'; workspaceId: string}
  | {
      /** Shows the next (1) or previous (-1) workspace, round the row. */
      type: 'step';
      by: 1 | -1;
    }
  | {
      /** Shows the workspace at a 1-based position, if there is one. */
      type: 'select';
      number: number;
    }
  | {type: 'rename'; workspaceId: string; name: string}
  | {
      /** Moves the workspace at one position to another (drag). */
      type: 'move';
      from: number;
      to: number;
    }
  | {
      /** Replaces the document with the same id (the shown one changed). */
      type: 'update';
      workspace: WorkspaceDocument;
    }
  | {
      /** Replaces the whole set (loaded from the server); closed are kept. */
      type: 'replace';
      set: WorkspaceSet;
    }
  | {
      /**
       * Gives every chart of every workspace the same settings (the chart
       * settings dialog's "Apply to all charts"); null returns them all to
       * the defaults. Heatmap tabs are left alone.
       */
      type: 'applyChartSettings';
      settings: ChartSettings | null;
    };

/**
 * Creates a set holding one workspace.
 * @param workspace The workspace, shown.
 * @param nowMs Creation time (UTC epoch ms).
 * @return Set.
 */
export function createWorkspaceSet(
  workspace: WorkspaceDocument,
  nowMs: number
): WorkspaceSet {
  return {
    schema_version: WORKSPACE_SET_VERSION,
    active_workspace_id: workspace.workspace_id,
    workspaces: [workspace],
    updated_at_ms: nowMs,
  };
}

/**
 * Returns the shown workspace.
 * @param set Workspace set.
 * @return Active workspace, or the first when the active id is stale.
 * @throws `Error` when the set is empty, which a valid set never is.
 */
export function activeWorkspace(set: WorkspaceSet): WorkspaceDocument {
  const doc =
    set.workspaces.find(w => w.workspace_id === set.active_workspace_id) ??
    set.workspaces[0];
  if (!doc) throw new Error('Workspace set is empty');
  return doc;
}

/**
 * Returns the index of the shown workspace.
 * @param set Workspace set.
 * @return Index, 0 when the active id is stale.
 */
export function activeWorkspaceIndex(set: WorkspaceSet): number {
  return Math.max(
    0,
    set.workspaces.findIndex(w => w.workspace_id === set.active_workspace_id)
  );
}

/**
 * Returns the first unused `Workspace n` name.
 * @param set Workspace set.
 * @return Name such as `Workspace 2`.
 */
export function freshWorkspaceName(set: WorkspaceSet): string {
  const names = new Set(set.workspaces.map(w => w.name));
  let n = 1;
  while (names.has(`Workspace ${n}`)) {
    n += 1;
  }
  return `Workspace ${n}`;
}

/**
 * Trims a workspace name to `MAX_WORKSPACE_NAME` characters.
 * @param name Typed name.
 * @return Trimmed name; empty when the name is blank.
 */
export function cleanWorkspaceName(name: string): string {
  return [...name.trim()].slice(0, MAX_WORKSPACE_NAME).join('').trim();
}

/**
 * Narrows a workspace list to the contract's nonempty tuple type. The
 * length is not checked.
 * @param workspaces Workspaces; the caller guarantees at least one.
 * @return The same array, typed as the contract's list.
 */
function asWorkspaces(
  workspaces: WorkspaceDocument[]
): WorkspaceSet['workspaces'] {
  return workspaces as WorkspaceSet['workspaces'];
}

/**
 * Inserts a workspace at an index and shows it; refused when the set is
 * full or the id is taken.
 * @param state Current state.
 * @param index Index for the new workspace (clamped to the row).
 * @param workspace Workspace to insert.
 * @param closed Closed list of the result.
 * @return Next state, or `state` when refused.
 */
function insert(
  state: WorkspaceSetState,
  index: number,
  workspace: WorkspaceDocument,
  closed: readonly ClosedWorkspace[] = state.closed
): WorkspaceSetState {
  const {set} = state;
  if (
    set.workspaces.length >= MAX_WORKSPACES ||
    set.workspaces.some(w => w.workspace_id === workspace.workspace_id)
  ) {
    return state;
  }
  const at = Math.max(0, Math.min(index, set.workspaces.length));
  const workspaces = [...set.workspaces];
  workspaces.splice(at, 0, workspace);
  return {
    set: {
      ...set,
      workspaces: asWorkspaces(workspaces),
      active_workspace_id: workspace.workspace_id,
    },
    closed,
  };
}

/**
 * Closes the workspace at an index, keeping it for `reopen`. Closing the
 * shown one shows its right neighbour, else its left one.
 * @param state Current state.
 * @param index Index of the workspace.
 * @return Next state, or `state` for the last workspace or a bad index.
 */
function closeAt(state: WorkspaceSetState, index: number): WorkspaceSetState {
  const {set} = state;
  const closing = set.workspaces[index];
  if (set.workspaces.length <= 1 || !closing) return state;
  const workspaces = set.workspaces.filter((_, i) => i !== index);
  let active = set.active_workspace_id;
  if (closing.workspace_id === active) {
    const neighbour = workspaces[Math.min(index, workspaces.length - 1)];
    active = neighbour?.workspace_id ?? active;
  }
  return {
    set: {
      ...set,
      workspaces: asWorkspaces(workspaces),
      active_workspace_id: active,
    },
    closed: [...state.closed, {index, workspace: closing}].slice(
      -MAX_CLOSED_WORKSPACES
    ),
  };
}

/**
 * Shows the workspace at an index.
 * @param state Current state.
 * @param index Index of the workspace.
 * @return Next state, or `state` when it is shown already or missing.
 */
function showAt(state: WorkspaceSetState, index: number): WorkspaceSetState {
  const target = state.set.workspaces[index];
  if (!target || target.workspace_id === state.set.active_workspace_id) {
    return state;
  }
  return {
    ...state,
    set: {...state.set, active_workspace_id: target.workspace_id},
  };
}

/**
 * Applies a set action without touching `updated_at_ms`.
 * @param state Current state.
 * @param action Action.
 * @param nowMs Current time (UTC epoch ms) for new documents.
 * @return Next state; `state` itself when nothing changed.
 */
function reduceSet(
  state: WorkspaceSetState,
  action: WorkspaceSetAction,
  nowMs: number
): WorkspaceSetState {
  const {set} = state;
  const indexOf = (id: string) =>
    set.workspaces.findIndex(w => w.workspace_id === id);
  switch (action.type) {
    case 'new': {
      const chart = activeChart(activeWorkspace(set));
      const workspace = createDefaultWorkspace({
        workspaceId: action.workspaceId,
        instrumentId: action.instrumentId ?? chart.instrument_id,
        timeframe: action.timeframe ?? chart.timeframe,
        nowMs,
      });
      workspace.name = freshWorkspaceName(set);
      return insert(state, set.workspaces.length, workspace);
    }
    case 'duplicate': {
      const index = indexOf(action.workspaceId);
      const source = set.workspaces[index];
      if (!source) return state;
      const copy: WorkspaceDocument = {
        ...structuredClone(source),
        workspace_id: action.newId,
        name:
          cleanWorkspaceName(`${source.name} copy`) || freshWorkspaceName(set),
        updated_at_ms: nowMs,
      };
      return insert(state, index + 1, copy);
    }
    case 'close':
      return closeAt(state, indexOf(action.workspaceId));
    case 'closeOthers': {
      const index = indexOf(action.workspaceId);
      const kept = set.workspaces[index];
      if (!kept || set.workspaces.length <= 1) return state;
      // Closed right to left, so reopening brings them back in place.
      let next: WorkspaceSetState = {
        ...state,
        set: {...set, active_workspace_id: kept.workspace_id},
      };
      for (let i = set.workspaces.length - 1; i >= 0; i -= 1) {
        if (i !== index) next = closeAt(next, i);
      }
      return next;
    }
    case 'reopen': {
      const last = state.closed[state.closed.length - 1];
      if (!last) return state;
      const next = insert(
        state,
        last.index,
        last.workspace,
        state.closed.slice(0, -1)
      );
      return next;
    }
    case 'activate':
      return showAt(state, indexOf(action.workspaceId));
    case 'step': {
      const count = set.workspaces.length;
      return showAt(
        state,
        (activeWorkspaceIndex(set) + action.by + count) % count
      );
    }
    case 'select':
      return Number.isInteger(action.number) && action.number >= 1
        ? showAt(state, action.number - 1)
        : state;
    case 'rename': {
      const name = cleanWorkspaceName(action.name);
      const index = indexOf(action.workspaceId);
      const target = set.workspaces[index];
      if (!name || !target || target.name === name) return state;
      const workspaces = [...set.workspaces];
      workspaces[index] = {...target, name, updated_at_ms: nowMs};
      return {...state, set: {...set, workspaces: asWorkspaces(workspaces)}};
    }
    case 'move': {
      const count = set.workspaces.length;
      const {from, to} = action;
      if (
        !Number.isInteger(from) ||
        !Number.isInteger(to) ||
        from < 0 ||
        to < 0 ||
        from >= count ||
        to >= count ||
        from === to
      ) {
        return state;
      }
      const workspaces = [...set.workspaces];
      const [moved] = workspaces.splice(from, 1);
      if (!moved) return state;
      workspaces.splice(to, 0, moved);
      return {...state, set: {...set, workspaces: asWorkspaces(workspaces)}};
    }
    case 'update': {
      const index = indexOf(action.workspace.workspace_id);
      if (index < 0 || set.workspaces[index] === action.workspace) {
        return state;
      }
      const workspaces = [...set.workspaces];
      workspaces[index] = action.workspace;
      return {...state, set: {...set, workspaces: asWorkspaces(workspaces)}};
    }
    case 'replace':
      return action.set === set ? state : {...state, set: action.set};
    case 'applyChartSettings': {
      const workspaces = set.workspaces.map(doc => ({
        ...doc,
        charts: asCharts(
          doc.charts.map(chart =>
            chart.view_type === 'heatmap'
              ? chart
              : withChartSettings(chart, action.settings)
          )
        ),
        updated_at_ms: nowMs,
      }));
      return {...state, set: {...set, workspaces: asWorkspaces(workspaces)}};
    }
    default:
      return state;
  }
}

/**
 * Applies a set action (pure) and stamps the set's `updated_at_ms` when it
 * changed (a replaced set keeps its own time).
 * @param state Current state.
 * @param action Action.
 * @param nowMs Current time (UTC epoch ms).
 * @return Next state; `state` itself when nothing changed.
 */
export function workspaceSetReducer(
  state: WorkspaceSetState,
  action: WorkspaceSetAction,
  nowMs: number
): WorkspaceSetState {
  const next = reduceSet(state, action, nowMs);
  if (next === state || action.type === 'replace') return next;
  return next.set === state.set
    ? next
    : {...next, set: {...next.set, updated_at_ms: nowMs}};
}

/** Outcome of reading a stored or downloaded set. */
export type WorkspaceSetParseResult =
  {ok: true; set: WorkspaceSet} | {ok: false; error: string};

/**
 * Validates a set from storage or the server, migrating each document
 * (`readWorkspaceDocument`). A document that fails is left out rather
 * than losing the others; a repeated id keeps the first; a stale active id
 * falls back to the first workspace.
 * @param value Parsed JSON.
 * @param nowMs Current time (UTC epoch ms) for migrations.
 * @return The set, or an error when no workspace is usable.
 */
export function readWorkspaceSet(
  value: unknown,
  nowMs: number
): WorkspaceSetParseResult {
  if (!value || typeof value !== 'object' || Array.isArray(value)) {
    return {
      ok: false,
      error: translate('Workspace set must be an object', 'shell'),
    };
  }
  const raw = value as Partial<Record<keyof WorkspaceSet, unknown>>;
  if (typeof raw.schema_version !== 'number') {
    return {
      ok: false,
      error: translate('Workspace set has no version', 'shell'),
    };
  }
  if (raw.schema_version > WORKSPACE_SET_VERSION) {
    return {
      ok: false,
      error: translate(
        'These workspaces were saved by a newer Joseph version (format {{version}})',
        'shell',
        {version: raw.schema_version}
      ),
    };
  }
  if (raw.schema_version !== WORKSPACE_SET_VERSION) {
    return {
      ok: false,
      error: translate('Unsupported workspace set version', 'shell'),
    };
  }
  if (!Array.isArray(raw.workspaces)) {
    return {
      ok: false,
      error: translate('Workspace set has no workspaces', 'shell'),
    };
  }
  const workspaces: WorkspaceDocument[] = [];
  for (const item of raw.workspaces.slice(0, MAX_WORKSPACES)) {
    // Sets came after schema v1, so an entry without a version is broken,
    // not the V4 starter shape that `readWorkspaceDocument` would adopt.
    if (
      !item ||
      typeof item !== 'object' ||
      typeof (item as {schema_version?: unknown}).schema_version !== 'number'
    ) {
      continue;
    }
    const parsed = readWorkspaceDocument(item, nowMs);
    if (
      parsed.ok &&
      !workspaces.some(w => w.workspace_id === parsed.workspace.workspace_id)
    ) {
      workspaces.push(parsed.workspace);
    }
  }
  const first = workspaces[0];
  if (!first) {
    return {
      ok: false,
      error: translate('No saved workspace could be read', 'shell'),
    };
  }
  const active =
    typeof raw.active_workspace_id === 'string' &&
    workspaces.some(w => w.workspace_id === raw.active_workspace_id)
      ? raw.active_workspace_id
      : first.workspace_id;
  return {
    ok: true,
    set: {
      schema_version: WORKSPACE_SET_VERSION,
      active_workspace_id: active,
      workspaces: asWorkspaces(workspaces),
      updated_at_ms:
        typeof raw.updated_at_ms === 'number' && raw.updated_at_ms >= 0
          ? raw.updated_at_ms
          : nowMs,
    },
  };
}

/** Storage key of the browser's workspace set. */
export const WORKSPACE_SET_KEY = 'joseph.workspace-set.v1';

/** A set saved in the browser with its server sync state. */
export interface StoredWorkspaceSet {
  /** The set. */
  set: WorkspaceSet;
  /** Server revision the set was last synced with (0 = never). */
  revision: number;
  /** Whether the set changed since it was last saved to the server. */
  dirty: boolean;
}

/**
 * Saves workspace sets in browser storage under `WORKSPACE_SET_KEY`.
 * Before sets existed the Terminal saved one workspace under
 * `joseph.workspace.v1.<id>`; `load` adopts it as a set of one, so the
 * user's layout, charts and panels carry over.
 */
export class WorkspaceSetRepository {
  /**
   * Creates the repository.
   * @param storage Browser storage.
   * @param legacy Repository of single workspace documents.
   * @param legacyId Id of the single workspace saved before sets.
   */
  constructor(
    private readonly storage: WorkspaceStorage,
    private readonly legacy: WorkspaceRepository,
    private readonly legacyId = 'default'
  ) {}

  /**
   * Loads the saved set, or adopts the single saved workspace.
   * @param nowMs Current time (UTC epoch ms) for migrations.
   * @return Stored set, or null when nothing usable is saved.
   */
  load(nowMs: number): StoredWorkspaceSet | null {
    const text = this.storage.getItem(WORKSPACE_SET_KEY);
    if (text) {
      try {
        const raw = JSON.parse(text) as Partial<StoredWorkspaceSet>;
        const parsed = readWorkspaceSet(raw.set, nowMs);
        if (parsed.ok) {
          return {
            set: parsed.set,
            revision:
              typeof raw.revision === 'number' && raw.revision >= 0
                ? raw.revision
                : 0,
            dirty: raw.dirty !== false,
          };
        }
      } catch {
        // Unreadable: fall through to the single saved workspace.
      }
    }
    const single = this.legacy.load(this.legacyId, nowMs);
    return single
      ? {set: createWorkspaceSet(single, nowMs), revision: 0, dirty: true}
      : null;
  }

  /**
   * Saves a set and its sync state.
   * @param stored Set, server revision and dirty flag.
   */
  save(stored: StoredWorkspaceSet): void {
    this.storage.setItem(WORKSPACE_SET_KEY, JSON.stringify(stored));
  }
}
