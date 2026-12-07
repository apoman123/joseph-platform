/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The keymap model: loading the generated contract, chord
 * spellings, overrides that survive a save, conflicts and the Terminal
 * bindings derived from it.
 */

import keymapJson from '@joseph/contracts/default-keymap.json';
import {describe, expect, it} from 'vitest';
import {
  ACTION_COMMANDS,
  DEFAULT_HOTKEYS,
  DEFAULT_KEYMAP,
  TERMINAL_HOTKEYS,
  chordToCombo,
  comboForCommand,
  comboLabel,
  comboToChord,
  contextBindings,
  isAssignableCombo,
  isBrowserReservedCombo,
  keymapCommandBindings,
  parseKeymapContract,
  resetShortcut,
  resolveKeymap,
  sanitizeKeymapOverrides,
  setShortcut,
  shortcutConflicts,
  webDefaultCombo,
} from './keymap';
import {
  createChartState,
  createDefaultWorkspace,
  cycleLayout,
  neighborChartId,
} from './workspace';

/**
 * Returns a deep copy of the shipped contract JSON for editing.
 * @return Mutable copy.
 */
function contractCopy(): {
  version: number;
  actions: Array<Record<string, unknown>>;
  [member: string]: unknown;
} {
  return JSON.parse(JSON.stringify(keymapJson)) as ReturnType<
    typeof contractCopy
  >;
}

/**
 * Returns a shipped action by id.
 * @param id Stable action id.
 * @return The action.
 * @throws `Error` when the contract has no such action.
 */
function action(id: string) {
  const found = DEFAULT_KEYMAP.actions.find(a => a.id === id);
  if (!found) throw new Error(`no action ${id}`);
  return found;
}

describe('keymap contract', () => {
  it('loads the 73 actions in five categories from the generated JSON', () => {
    expect(DEFAULT_KEYMAP.version).toBe(1);
    expect(DEFAULT_KEYMAP.actions).toHaveLength(73);
    expect(new Set(DEFAULT_KEYMAP.actions.map(a => a.id)).size).toBe(73);
    expect(DEFAULT_KEYMAP.categories.map(c => c.id)).toEqual([
      'general',
      'price-scale',
      'workspaces',
      'charts',
      'drawing-tools',
    ]);
    const count = (category: string) =>
      DEFAULT_KEYMAP.actions.filter(a => a.category === category).length;
    expect(count('drawing-tools')).toBe(40);
    expect(DEFAULT_KEYMAP.actions.filter(a => a.combo === null)).toHaveLength(
      9
    );
    expect(action('drawing.tool.trendline')).toMatchObject({
      title: 'Trend line',
      chord: 'Alt T',
      combo: 'alt+t',
      browserReserved: false,
      webAlternative: null,
    });
    expect(action('workspace.new')).toMatchObject({
      chord: 'Ctrl T',
      combo: 'mod+t',
      browserReserved: true,
      webAlternative: {chord: 'Ctrl Alt N', combo: 'alt+mod+n'},
    });
  });

  it('rejects malformed contracts', () => {
    expect(() => parseKeymapContract(null)).toThrow(/object/);
    expect(() => parseKeymapContract({...contractCopy(), version: 2})).toThrow(
      /version/
    );
    const missingId = contractCopy();
    delete missingId.actions[0]?.['id'];
    expect(() => parseKeymapContract(missingId)).toThrow(/"id"/);
    const badCategory = contractCopy();
    if (badCategory.actions[0]) badCategory.actions[0]['category'] = 'nope';
    expect(() => parseKeymapContract(badCategory)).toThrow(/category/);
    const twice = contractCopy();
    twice.actions.push({...twice.actions[0]});
    expect(() => parseKeymapContract(twice)).toThrow(/twice/);
    const mismatch = contractCopy();
    if (mismatch.actions[0]) mismatch.actions[0]['combo'] = 'alt+z';
    expect(() => parseKeymapContract(mismatch)).toThrow(/default chord/);
    expect(() => parseKeymapContract({...contractCopy(), keys: 1})).toThrow(
      /"keys"/
    );
  });

  it('loads the focus contexts and the script editor keys', () => {
    expect(DEFAULT_KEYMAP.contexts).toHaveLength(14);
    const text = contextBindings(DEFAULT_KEYMAP, 'editorText');
    const commands = text.map(binding => [binding.combo, binding.command]);
    // The text area's own keys first, then the editor tab's, then the
    // workspace's redo fallback (an action, so it has no command).
    expect(commands).toEqual([
      ['tab', 'editor.indent'],
      ['shift+tab', 'editor.outdent'],
      ['enter', 'editor.newline'],
      ['mod+/', 'editor.comment.toggle'],
      ['mod+enter', 'editor.run'],
      ['mod+s', 'editor.save'],
      ['mod+w', 'editor.tab.close'],
      ['mod+b', 'editor.sidebar.toggle'],
      ['shift+mod+z', null],
    ]);
    const editorText = DEFAULT_KEYMAP.contexts.find(c => c.id === 'editorText');
    expect(editorText?.allowsGlobalBindings).toBe(false);
    expect(editorText?.parent).toBe('editor');
    const chart = contextBindings(DEFAULT_KEYMAP, 'chart');
    expect(chart.some(binding => binding.pattern === 'anyDigit')).toBe(true);
    expect(contextBindings(DEFAULT_KEYMAP, 'nope')).toEqual([]);
  });

  it('reads contracts without contexts and rejects malformed ones', () => {
    const old = contractCopy();
    delete old['contexts'];
    expect(parseKeymapContract(old).contexts).toEqual([]);
    const contexts = () =>
      contractCopy()['contexts'] as Array<Record<string, unknown>>;
    const withContexts = (list: unknown) => ({
      ...contractCopy(),
      contexts: list,
    });
    const twice = contexts();
    twice.push({...twice[0]});
    expect(() => parseKeymapContract(withContexts(twice))).toThrow(/twice/);
    const orphan = contexts();
    if (orphan[1]) orphan[1]['parent'] = 'nowhere';
    expect(() => parseKeymapContract(withContexts(orphan))).toThrow(
      /unknown parent/
    );
    const bad = contexts();
    const editor = bad.find(context => context['id'] === 'editor');
    if (editor) {
      editor['bindings'] = [
        {
          pattern: 'exact',
          chord: 'Ctrl S',
          combo: 'mod+s',
          command: 'editor.save',
          action: 'workspace.new',
          precedence: 'override',
        },
      ];
    }
    expect(() => parseKeymapContract(withContexts(bad))).toThrow(
      /one command or action/
    );
  });

  it('converts every default chord to its combo and back', () => {
    for (const entry of DEFAULT_KEYMAP.actions) {
      if (entry.chord === null || entry.combo === null) continue;
      expect(chordToCombo(entry.chord)).toBe(entry.combo);
      expect(comboToChord(entry.combo)).toBe(entry.chord);
    }
    expect(chordToCombo('cmd+shift+z')).toBe('shift+mod+z');
    expect(chordToCombo('Option PgDn')).toBe(null);
    expect(chordToCombo('Option PageDown')).toBe('alt+pagedown');
    expect(chordToCombo('Alt Plus')).toBe('alt+plus');
    expect(chordToCombo('Ctrl Shift')).toBe(null);
    expect(chordToCombo('Alt T H')).toBe(null);
    expect(chordToCombo('')).toBe(null);
    expect(comboToChord('shift+alt+mod+arrowleft')).toBe(
      'Ctrl Alt Shift ArrowLeft'
    );
    expect(comboToChord('alt+nosuchkey')).toBe(null);
  });

  it('labels combos per platform', () => {
    expect(comboLabel('shift+alt+r')).toBe('Alt+Shift+R');
    expect(comboLabel('shift+mod+t', true)).toBe('Cmd+Shift+T');
    expect(comboLabel('alt+pagedown')).toBe('Alt+Page Down');
    expect(comboLabel('alt+arrowleft', true)).toBe('Option+←');
  });

  it('knows which combos may be assigned and which browsers keep', () => {
    expect(isAssignableCombo('alt+t')).toBe(true);
    expect(isAssignableCombo('mod+k')).toBe(true);
    expect(isAssignableCombo('f5')).toBe(true);
    expect(isAssignableCombo('t')).toBe(false);
    expect(isAssignableCombo('shift+t')).toBe(false);
    expect(isAssignableCombo('alt+escape')).toBe(false);
    expect(isAssignableCombo('mod+delete')).toBe(false);
    expect(isBrowserReservedCombo('mod+w')).toBe(true);
    expect(isBrowserReservedCombo('shift+mod+tab')).toBe(true);
    expect(isBrowserReservedCombo('alt+w')).toBe(false);
    for (const entry of DEFAULT_KEYMAP.actions) {
      const combo = webDefaultCombo(entry);
      if (combo) expect(isBrowserReservedCombo(combo)).toBe(false);
    }
  });
});

describe('Terminal bindings', () => {
  it('maps actions to Terminal commands and lists the rest unavailable', () => {
    const ids = new Set(DEFAULT_KEYMAP.actions.map(a => a.id));
    for (const id of Object.keys(ACTION_COMMANDS)) {
      expect(ids).toContain(id);
    }
    const keymap = resolveKeymap({});
    const unavailable = keymap.shortcuts
      .filter(s => s.command === null)
      .map(s => s.action.id);
    expect(unavailable).toContain('alert.create');
    expect(unavailable).toContain('workspace.new');
    expect(unavailable).toContain('drawing.tool.measure');
    expect(unavailable).toHaveLength(21);
  });

  it('derives the default hotkeys from the contract', () => {
    expect(DEFAULT_HOTKEYS['alt+m']).toBe('market.overview.toggle');
    expect(DEFAULT_HOTKEYS['alt+t']).toBe('drawing.tool.trendline');
    expect(DEFAULT_HOTKEYS['shift+alt+q']).toBe('drawing.tool.price-range');
    expect(DEFAULT_HOTKEYS['shift+alt+r']).toBe('drawing.tool.rectangle');
    expect(DEFAULT_HOTKEYS['alt+r']).toBe('chart.fit');
    expect(DEFAULT_HOTKEYS['alt+s']).toBe('chart.screenshot');
    expect(DEFAULT_HOTKEYS['mod+z']).toBe('drawing.undo');
    expect(DEFAULT_HOTKEYS['mod+y']).toBe('drawing.redo');
    expect(DEFAULT_HOTKEYS['shift+mod+z']).toBe('drawing.redo');
    expect(DEFAULT_HOTKEYS['mod+k']).toBe('palette.open');
    // Alt 1 to 9 are the workspace keys; the grid layouts use Alt Shift.
    expect(DEFAULT_HOTKEYS['alt+1']).toBeUndefined();
    expect(DEFAULT_HOTKEYS['shift+alt+1']).toBe('layout.1');
    expect(DEFAULT_HOTKEYS['shift+alt+8']).toBe('layout.8');
    expect(DEFAULT_HOTKEYS['alt+pagedown']).toBe('layout.next');
    // Unavailable actions bind nothing (Alt+Shift+M is the Measure action).
    expect(DEFAULT_HOTKEYS['shift+alt+m']).toBeUndefined();
    expect(DEFAULT_HOTKEYS['mod+t']).toBeUndefined();
  });

  it('keeps the fixed Terminal keys clear of the default shortcuts', () => {
    const bindings = keymapCommandBindings(resolveKeymap({}));
    // Every action of the contract counts, also those the Terminal cannot
    // run yet (workspaces): wiring one must not take a fixed key's chord.
    const defaults = new Set(
      DEFAULT_KEYMAP.actions.flatMap(action => [
        action.combo,
        action.webAlternative?.combo ?? null,
      ])
    );
    for (const combo of Object.keys(TERMINAL_HOTKEYS)) {
      expect(bindings.has(combo)).toBe(false);
      expect(defaults.has(combo), combo).toBe(false);
    }
  });

  it('finds the key that runs a command', () => {
    const keymap = resolveKeymap({'chart.view.reset': 'Alt F12'});
    expect(comboForCommand(keymap, 'chart.fit')).toBe('alt+f12');
    expect(comboForCommand(keymap, 'chart.replay.toggle')).toBe('alt+k');
    expect(comboForCommand(keymap, 'nothing')).toBe(null);
  });
});

describe('keymap overrides', () => {
  it('survive a save and load, keeping unknown action ids', () => {
    let overrides = setShortcut({}, 'chart.scale.log', 'shift+alt+mod+l');
    overrides = setShortcut(overrides, 'drawing.tool.ray', null);
    overrides = {...overrides, 'future.action': 'Alt F9'};
    expect(overrides).toEqual({
      'chart.scale.log': 'Ctrl Alt Shift L',
      'drawing.tool.ray': '',
      'future.action': 'Alt F9',
    });
    const loaded = sanitizeKeymapOverrides(
      JSON.parse(JSON.stringify(overrides))
    );
    expect(loaded).toEqual(overrides);
    const keymap = resolveKeymap(loaded);
    const find = (id: string) => keymap.shortcuts.find(s => s.action.id === id);
    expect(find('chart.scale.log')).toMatchObject({
      combo: 'shift+alt+mod+l',
      overridden: true,
    });
    expect(find('drawing.tool.ray')).toMatchObject({
      combo: null,
      overridden: true,
    });
    expect(keymap.unknown).toEqual({'future.action': 'Alt F9'});
    expect(resetShortcut(loaded, 'chart.scale.log')).toEqual({
      'drawing.tool.ray': '',
      'future.action': 'Alt F9',
    });
  });

  it('drops non-string values and reports unusable chords', () => {
    expect(sanitizeKeymapOverrides(['x'])).toEqual({});
    expect(sanitizeKeymapOverrides({a: 1, b: 'Alt B'})).toEqual({b: 'Alt B'});
    const keymap = resolveKeymap({
      'chart.scale.log': 'Alt Nope',
      'chart.scale.percent': 'Shift P',
      'chart.scale.auto': 'Alt U',
    });
    expect(keymap.issues).toEqual([
      {id: 'chart.scale.log', value: 'Alt Nope', reason: 'invalid'},
      {id: 'chart.scale.percent', value: 'Shift P', reason: 'not-assignable'},
    ]);
    // Invalid entries keep the default; a default value is no override.
    for (const shortcut of keymap.shortcuts) {
      expect(shortcut.overridden).toBe(false);
    }
    expect(
      setShortcut({'alert.create': 'Alt F1'}, 'alert.create', 'alt+a')
    ).toEqual({});
    expect(() => setShortcut({}, 'no.such.action', 'alt+a')).toThrow();
  });

  it('use the Web alternative unless the user chose a key', () => {
    const keymap = resolveKeymap({'workspace.close': 'Ctrl Alt F4'});
    const find = (id: string) =>
      keymap.shortcuts.find(s => s.action.id === id)?.combo;
    expect(find('workspace.new')).toBe('alt+mod+n');
    expect(find('workspace.close')).toBe('alt+mod+f4');
  });

  it('report conflicts with the user-bound action running first', () => {
    const overrides = setShortcut({}, 'chart.scale.log', 'alt+t');
    const keymap = resolveKeymap(overrides);
    expect(shortcutConflicts(keymap)).toEqual([
      {
        combo: 'alt+t',
        actionIds: ['chart.scale.log', 'drawing.tool.trendline'],
      },
    ]);
    expect(keymapCommandBindings(keymap).get('alt+t')).toBe('chart.scale.log');
    expect(shortcutConflicts(resolveKeymap({}))).toEqual([]);
  });
});

describe('layout navigation', () => {
  it('cycles layouts and moves focus across the chart grid', () => {
    expect(cycleLayout('1', 1)).toBe('2h');
    expect(cycleLayout('1', -1)).toBe('8');
    expect(cycleLayout('8', 1)).toBe('1');
    const base = createDefaultWorkspace({
      workspaceId: 'w',
      instrumentId: 'mock:perp:BTCUSD',
      timeframe: '5m',
      nowMs: 1,
    });
    const chart = (id: string) =>
      createChartState(id, 'mock:perp:BTCUSD', '5m');
    const doc = {
      ...base,
      layout: '4' as const,
      charts: [chart('c0'), chart('c1'), chart('c2'), chart('c3')] as [
        ReturnType<typeof chart>,
        ...Array<ReturnType<typeof chart>>,
      ],
      active_chart_id: 'c0',
    };
    expect(neighborChartId(doc, 'right')).toBe('c1');
    expect(neighborChartId(doc, 'down')).toBe('c2');
    expect(neighborChartId(doc, 'left')).toBe(null);
    expect(neighborChartId(doc, 'up')).toBe(null);
    expect(neighborChartId({...doc, active_chart_id: 'c3'}, 'up')).toBe('c1');
  });
});
