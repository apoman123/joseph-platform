/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The keyboard shortcut model: the 76 configurable actions of
 * the generated keymap contract (`@joseph/contracts/default-keymap.json`,
 * written by the Rust `joseph-terminal-keymap` crate), the Terminal command
 * each one runs, the fixed Terminal keys, user overrides and conflicts.
 *
 * Combos are normalized strings (`shift+alt+mod+key`, where `mod` is Ctrl
 * or Cmd). Saved overrides map a stable action id to a chord in the crate's
 * stored syntax (`Ctrl Alt Shift T`, `''` for unbound), so the Rust
 * Terminal reads the same settings; ids this version does not know are
 * kept.
 */

import keymapJson from '@joseph/contracts/default-keymap.json';

/** A chord in both spellings. */
export interface KeymapChord {
  /** Stored form, such as `Ctrl Alt N`. */
  chord: string;
  /** Normalized combo, such as `alt+mod+n`. */
  combo: string;
}

/** One configurable action of the keymap contract. */
export interface KeymapAction {
  /** Stable action id, the key of saved overrides. */
  id: string;
  /** English display title. */
  title: string;
  /** Category id. */
  category: string;
  /** Default chord in stored form, or null when unbound by default. */
  chord: string | null;
  /** Default combo, or null when unbound by default. */
  combo: string | null;
  /** Whether browsers keep the default chord for themselves. */
  browserReserved: boolean;
  /** Chord the Web build uses instead of a browser-reserved default. */
  webAlternative: KeymapChord | null;
}

/** A category of the settings list. */
export interface KeymapCategory {
  /** Category id. */
  id: string;
  /** English display title. */
  title: string;
}

/** A key a chord can name. */
export interface KeymapKey {
  /** Stored name, such as `PageDown`. */
  name: string;
  /** Combo spelling, such as `pagedown`. */
  combo: string;
  /** Short display label, such as `Page Down`. */
  label: string;
}

/** One fixed, non-configurable key of a focus context. */
export interface KeymapContextBinding {
  /** `exact` for one chord, `anyDigit` or `anyLetter` for a key class. */
  pattern: 'exact' | 'anyDigit' | 'anyLetter';
  /** Stored chord of an exact pattern, otherwise null. */
  chord: string | null;
  /** Normalized combo of an exact pattern, otherwise null. */
  combo: string | null;
  /** Fixed command id, such as `editor.save`, or null for an action. */
  command: string | null;
  /** Configurable action id this key also runs, or null for a command. */
  action: string | null;
  /** Whether the key wins over global bindings or only fills in for them. */
  precedence: 'override' | 'fallback';
}

/** A focus context of the keymap and its fixed keys. */
export interface KeymapContext {
  /** Stable context id, such as `editorText`. */
  id: string;
  /** Id of the context whose keys apply after this one's, or null. */
  parent: string | null;
  /** Whether configurable global bindings may fire in this context. */
  allowsGlobalBindings: boolean;
  /** The context's own fixed keys. */
  bindings: readonly KeymapContextBinding[];
}

/** The parsed keymap contract. */
export interface KeymapContract {
  /** Contract format version. */
  version: number;
  /** Categories in list order. */
  categories: readonly KeymapCategory[];
  /** Every key a chord can name. */
  keys: readonly KeymapKey[];
  /** Combo keys that can never be assigned (Esc, Delete, Backspace). */
  unassignableKeys: readonly string[];
  /** Combo keys assignable without Ctrl/Cmd or Alt (function keys). */
  plainAssignableKeys: readonly string[];
  /** Combos browsers keep for their own tabs and windows. */
  browserReserved: readonly string[];
  /** The configurable actions in list order. */
  actions: readonly KeymapAction[];
  /** Focus contexts with their fixed keys; empty in older contracts. */
  contexts: readonly KeymapContext[];
}

/** Contract format version this Terminal reads. */
export const KEYMAP_CONTRACT_VERSION = 1;

/** Modifier order of normalized combos. */
const COMBO_MODIFIERS = ['shift', 'alt', 'mod'] as const;

/**
 * Returns whether a value is a non-empty string.
 * @param value Value to test.
 * @return True for strings with at least one character.
 */
function isText(value: unknown): value is string {
  return typeof value === 'string' && value.length > 0;
}

/**
 * Returns the array at `record[name]`.
 * @param record Parsed JSON object.
 * @param name Member name.
 * @return The array.
 * @throws `Error` when the member is not an array.
 */
function arrayMember(
  record: Record<string, unknown>,
  name: string
): readonly unknown[] {
  const value = record[name];
  if (!Array.isArray(value)) {
    throw new Error(`Keymap contract: "${name}" must be an array`);
  }
  return value;
}

/**
 * Returns `value` as a JSON object.
 * @param value Parsed JSON value.
 * @param what What the value is, for the error message.
 * @return The object.
 * @throws `Error` when the value is not a plain object.
 */
function objectOf(value: unknown, what: string): Record<string, unknown> {
  if (!value || typeof value !== 'object' || Array.isArray(value)) {
    throw new Error(`Keymap contract: ${what} must be an object`);
  }
  // Checked right above: a non-null, non-array object.
  return value as Record<string, unknown>;
}

/**
 * Returns the string members `names` of an object.
 * @param record Parsed JSON object.
 * @param names Members that must be non-empty strings.
 * @param what What the object is, for the error message.
 * @return The strings, by name.
 * @throws `Error` when a member is missing or not a non-empty string.
 */
function textMembers<K extends string>(
  record: Record<string, unknown>,
  names: readonly K[],
  what: string
): Record<K, string> {
  const out: Partial<Record<K, string>> = {};
  for (const name of names) {
    const value = record[name];
    if (!isText(value)) {
      throw new Error(`Keymap contract: ${what} needs a "${name}" string`);
    }
    out[name] = value;
  }
  // Every name was assigned in the loop.
  return out as Record<K, string>;
}

/**
 * Returns a list of non-empty strings.
 * @param record Parsed JSON object.
 * @param name Member name.
 * @return The strings.
 * @throws `Error` when the member is not an array of non-empty strings.
 */
function textList(
  record: Record<string, unknown>,
  name: string
): readonly string[] {
  const list = arrayMember(record, name);
  if (!list.every(isText)) {
    throw new Error(`Keymap contract: "${name}" must list strings`);
  }
  return list;
}

/**
 * Reads one fixed key of a focus context.
 * @param value Parsed JSON binding.
 * @param what Where it sits, for the error message.
 * @return The binding.
 * @throws `Error` when the pattern, chord, target or precedence is invalid.
 */
function contextBindingOf(value: unknown, what: string): KeymapContextBinding {
  const record = objectOf(value, what);
  const pattern = record['pattern'];
  const precedence = record['precedence'];
  const chord = record['chord'] ?? null;
  const combo = record['combo'] ?? null;
  const command = record['command'] ?? null;
  const action = record['action'] ?? null;
  if (
    pattern !== 'exact' &&
    pattern !== 'anyDigit' &&
    pattern !== 'anyLetter'
  ) {
    throw new Error(`Keymap contract: ${what} has an unknown pattern`);
  }
  if (precedence !== 'override' && precedence !== 'fallback') {
    throw new Error(`Keymap contract: ${what} has an unknown precedence`);
  }
  const exact = pattern === 'exact';
  if (
    exact ? !isText(chord) || !isText(combo) : chord !== null || combo !== null
  ) {
    throw new Error(`Keymap contract: ${what} has a bad chord`);
  }
  if (
    (command === null) === (action === null) ||
    (command !== null && !isText(command)) ||
    (action !== null && !isText(action))
  ) {
    throw new Error(`Keymap contract: ${what} needs one command or action`);
  }
  return {
    pattern,
    chord: isText(chord) ? chord : null,
    combo: isText(combo) ? combo : null,
    command: isText(command) ? command : null,
    action: isText(action) ? action : null,
    precedence,
  };
}

/**
 * Reads the focus contexts of a contract; older contracts have none.
 * @param root Parsed contract object.
 * @return The contexts.
 * @throws `Error` when a context is malformed, repeats or names an unknown
 *     parent.
 */
function contextsOf(root: Record<string, unknown>): KeymapContext[] {
  if (root['contexts'] === undefined) return [];
  const contexts = arrayMember(root, 'contexts').map((item, i) => {
    const record = objectOf(item, `context ${i}`);
    const {id} = textMembers(record, ['id'], 'a context');
    const parent = record['parent'] ?? null;
    if (parent !== null && !isText(parent)) {
      throw new Error(`Keymap contract: context ${id} has a bad parent`);
    }
    if (typeof record['allowsGlobalBindings'] !== 'boolean') {
      throw new Error(`Keymap contract: ${id} needs allowsGlobalBindings`);
    }
    const context: KeymapContext = {
      id,
      parent: isText(parent) ? parent : null,
      allowsGlobalBindings: record['allowsGlobalBindings'],
      bindings: arrayMember(record, 'bindings').map((binding, j) =>
        contextBindingOf(binding, `context ${id} binding ${j}`)
      ),
    };
    return context;
  });
  const ids = new Set<string>();
  for (const context of contexts) {
    if (ids.has(context.id)) {
      throw new Error(`Keymap contract: context ${context.id} appears twice`);
    }
    ids.add(context.id);
  }
  for (const context of contexts) {
    if (context.parent !== null && !ids.has(context.parent)) {
      throw new Error(`Keymap contract: ${context.id} has an unknown parent`);
    }
  }
  return contexts;
}

/**
 * Lists the fixed keys in effect in a focus context: its own, then its
 * parent's and so on, innermost first, so the first match wins.
 * @param contract Keymap contract.
 * @param contextId Context id, such as `editorText`.
 * @return The bindings; empty for an unknown context.
 */
export function contextBindings(
  contract: KeymapContract,
  contextId: string
): KeymapContextBinding[] {
  const byId = new Map(contract.contexts.map(context => [context.id, context]));
  const out: KeymapContextBinding[] = [];
  const seen = new Set<string>();
  let current = byId.get(contextId);
  while (current && !seen.has(current.id)) {
    seen.add(current.id);
    out.push(...current.bindings);
    current = current.parent === null ? undefined : byId.get(current.parent);
  }
  return out;
}

/**
 * Validates and reads the keymap contract.
 * @param value Parsed JSON (normally `default-keymap.json`).
 * @return The contract.
 * @throws `Error` when the value is not a contract of
 *     `KEYMAP_CONTRACT_VERSION`, an action names an unknown category, an
 *     id repeats, or a default combo disagrees with its chord.
 */
export function parseKeymapContract(value: unknown): KeymapContract {
  const root = objectOf(value, 'the contract');
  if (root['version'] !== KEYMAP_CONTRACT_VERSION) {
    throw new Error(
      `Keymap contract: version ${String(root['version'])} is not ${KEYMAP_CONTRACT_VERSION}`
    );
  }
  const categories = arrayMember(root, 'categories').map((item, i) =>
    textMembers(objectOf(item, `category ${i}`), ['id', 'title'], 'a category')
  );
  const keys = arrayMember(root, 'keys').map((item, i) =>
    textMembers(objectOf(item, `key ${i}`), ['name', 'combo', 'label'], 'a key')
  );
  const categoryIds = new Set(categories.map(c => c.id));
  const ids = new Set<string>();
  const partial: KeymapContract = {
    version: KEYMAP_CONTRACT_VERSION,
    categories,
    keys,
    unassignableKeys: textList(root, 'unassignableKeys'),
    plainAssignableKeys: textList(root, 'plainAssignableKeys'),
    browserReserved: textList(root, 'browserReserved'),
    actions: [],
    contexts: contextsOf(root),
  };
  const actions = arrayMember(root, 'actions').map((item, i) => {
    const record = objectOf(item, `action ${i}`);
    const text = textMembers(record, ['id', 'title', 'category'], 'an action');
    if (!categoryIds.has(text.category)) {
      throw new Error(`Keymap contract: ${text.id} has an unknown category`);
    }
    if (ids.has(text.id)) {
      throw new Error(`Keymap contract: ${text.id} appears twice`);
    }
    ids.add(text.id);
    const chord = record['chord'] ?? null;
    const combo = record['combo'] ?? null;
    if (
      (chord !== null || combo !== null) &&
      (!isText(chord) ||
        !isText(combo) ||
        chordToCombo(chord, partial) !== combo)
    ) {
      throw new Error(`Keymap contract: ${text.id} has a bad default chord`);
    }
    const alternative = record['webAlternative'] ?? null;
    let webAlternative: KeymapChord | null = null;
    if (alternative !== null) {
      webAlternative = textMembers(
        objectOf(alternative, `${text.id} webAlternative`),
        ['chord', 'combo'],
        'a Web alternative'
      );
    }
    if (typeof record['browserReserved'] !== 'boolean') {
      throw new Error(`Keymap contract: ${text.id} needs browserReserved`);
    }
    const action: KeymapAction = {
      ...text,
      chord: isText(chord) ? chord : null,
      combo: isText(combo) ? combo : null,
      browserReserved: record['browserReserved'],
      webAlternative,
    };
    return action;
  });
  return {...partial, actions};
}

/** The keymap contract shipped with this Terminal. */
export const DEFAULT_KEYMAP: KeymapContract = parseKeymapContract(keymapJson);

/** A combo split into its modifiers and key. */
interface ComboParts {
  /** Ctrl or Cmd. */
  mod: boolean;
  /** Alt (Option). */
  alt: boolean;
  /** Shift. */
  shift: boolean;
  /** Combo spelling of the key. */
  key: string;
}

/**
 * Splits a normalized combo into modifiers and key.
 * @param combo Normalized combo such as `shift+alt+t`.
 * @return Parts; the key is the last part.
 */
function comboParts(combo: string): ComboParts {
  const parts = combo.split('+');
  return {
    mod: parts.includes('mod'),
    alt: parts.includes('alt'),
    shift: parts.includes('shift'),
    key: parts[parts.length - 1] ?? '',
  };
}

/**
 * Joins modifiers and a key into a normalized combo.
 * @param parts Modifiers and key.
 * @return Combo such as `shift+alt+t`.
 */
function joinCombo(parts: ComboParts): string {
  return [...COMBO_MODIFIERS.filter(mod => parts[mod]), parts.key].join('+');
}

/**
 * Reads a chord in the crate's stored syntax (`Ctrl Alt Shift T`), leniently
 * like the crate: words separated by spaces or `+` in any order, `Ctrl`,
 * `Control`, `Cmd`, `Command`, `Meta` and `Mod` for Ctrl/Cmd, `Option` and
 * `Opt` for Alt, and any key's stored name or combo spelling, ignoring case.
 * @param chord Stored chord.
 * @param contract Keymap contract with the key table.
 * @return Normalized combo, or null when the chord is empty, names no key
 *     or two keys, or has an unknown word.
 */
export function chordToCombo(
  chord: string,
  contract: Pick<KeymapContract, 'keys'> = DEFAULT_KEYMAP
): string | null {
  const parts: ComboParts = {mod: false, alt: false, shift: false, key: ''};
  for (const word of chord.split(/[\s+]+/).filter(Boolean)) {
    const lower = word.toLowerCase();
    if (['ctrl', 'control', 'cmd', 'command', 'meta', 'mod'].includes(lower)) {
      parts.mod = true;
    } else if (['alt', 'option', 'opt'].includes(lower)) {
      parts.alt = true;
    } else if (lower === 'shift') {
      parts.shift = true;
    } else {
      const key = contract.keys.find(
        k => k.name.toLowerCase() === lower || k.combo === lower
      );
      if (!key || parts.key) return null;
      parts.key = key.combo;
    }
  }
  return parts.key ? joinCombo(parts) : null;
}

/**
 * Writes a normalized combo in the crate's stored chord syntax.
 * @param combo Normalized combo such as `shift+alt+t`.
 * @param contract Keymap contract with the key table.
 * @return Stored chord such as `Alt Shift T`, or null for an unknown key.
 */
export function comboToChord(
  combo: string,
  contract: Pick<KeymapContract, 'keys'> = DEFAULT_KEYMAP
): string | null {
  const parts = comboParts(combo);
  const key = contract.keys.find(k => k.combo === parts.key);
  if (!key) return null;
  return [
    ...(parts.mod ? ['Ctrl'] : []),
    ...(parts.alt ? ['Alt'] : []),
    ...(parts.shift ? ['Shift'] : []),
    key.name,
  ].join(' ');
}

/**
 * Returns the label of a combo for menus, tooltips and the settings list,
 * such as `Ctrl+Shift+T` (`Cmd+Shift+T` on macOS) or `Alt+Page Down`.
 * @param combo Normalized combo.
 * @param mac Whether to use macOS modifier names.
 * @param contract Keymap contract with the key table.
 * @return Label; an unknown key shows in upper case.
 */
export function comboLabel(
  combo: string,
  mac = false,
  contract: Pick<KeymapContract, 'keys'> = DEFAULT_KEYMAP
): string {
  const parts = comboParts(combo);
  const key =
    contract.keys.find(k => k.combo === parts.key)?.label ??
    parts.key.toUpperCase();
  return [
    ...(parts.mod ? [mac ? 'Cmd' : 'Ctrl'] : []),
    ...(parts.alt ? [mac ? 'Option' : 'Alt'] : []),
    ...(parts.shift ? ['Shift'] : []),
    key,
  ].join('+');
}

/**
 * Returns whether a user may give a combo to an action: it needs Ctrl/Cmd
 * or Alt (plain keys and Shift with a key type text) unless it is a
 * function key, and Esc, Delete and Backspace keep their fixed jobs.
 * @param combo Normalized combo.
 * @param contract Keymap contract with the key classes.
 * @return True when the combo may be assigned.
 */
export function isAssignableCombo(
  combo: string,
  contract: Pick<
    KeymapContract,
    'unassignableKeys' | 'plainAssignableKeys'
  > = DEFAULT_KEYMAP
): boolean {
  const parts = comboParts(combo);
  if (!parts.key || contract.unassignableKeys.includes(parts.key)) {
    return false;
  }
  return (
    parts.mod || parts.alt || contract.plainAssignableKeys.includes(parts.key)
  );
}

/**
 * Returns whether browsers keep a combo for their own tabs and windows, so
 * a page never receives it.
 * @param combo Normalized combo.
 * @param contract Keymap contract.
 * @return True for combos such as `mod+t` and `mod+tab`.
 */
export function isBrowserReservedCombo(
  combo: string,
  contract: Pick<KeymapContract, 'browserReserved'> = DEFAULT_KEYMAP
): boolean {
  return contract.browserReserved.includes(combo);
}

/**
 * Returns the combo the Web Terminal binds to an action by default: the Web
 * alternative when browsers keep the default, else the default.
 * @param action Keymap action.
 * @return Combo, or null when the action starts unbound.
 */
export function webDefaultCombo(action: KeymapAction): string | null {
  return action.browserReserved && action.webAlternative
    ? action.webAlternative.combo
    : action.combo;
}

/**
 * Terminal command run by each keymap action, keyed by stable action id.
 * Every action has one. A drawing tool action arms the tool the drawing
 * toolbar shows for it (the `reference.*` tools; the engine-backed anchored
 * VWAP and regression channel), so the toolbar marks the tool a shortcut
 * armed. The eraser, measure and zoom actions arm pointer modes. Actions
 * missing here (in a newer contract) show as unavailable in the settings.
 */
export const ACTION_COMMANDS: Readonly<Record<string, string>> = {
  'alert.create': 'alert.create',
  'chart.view.reset': 'chart.fit',
  'chart.snapshot': 'chart.screenshot',
  'watchlist.add-symbol': 'watchlist.add',
  'market.overview.toggle': 'market.overview.toggle',
  'app.fullscreen.toggle': 'app.fullscreen.toggle',
  'drawing.undo': 'drawing.undo',
  'drawing.redo': 'drawing.redo',
  'drawing.hide-all.toggle': 'drawing.hide-all.toggle',
  'chart.scale.log': 'chart.scale.log',
  'chart.scale.percent': 'chart.scale.percent',
  'chart.scale.auto': 'chart.scale.auto',
  'workspace.next': 'workspace.next',
  'workspace.previous': 'workspace.previous',
  'workspace.new': 'workspace.new',
  'workspace.close': 'workspace.close',
  'workspace.reopen': 'workspace.reopen',
  'workspace.switch.1': 'workspace.switch.1',
  'workspace.switch.2': 'workspace.switch.2',
  'workspace.switch.3': 'workspace.switch.3',
  'workspace.switch.4': 'workspace.switch.4',
  'workspace.switch.5': 'workspace.switch.5',
  'workspace.switch.6': 'workspace.switch.6',
  'workspace.switch.7': 'workspace.switch.7',
  'workspace.switch.8': 'workspace.switch.8',
  'workspace.switch.9': 'workspace.switch.9',
  'layout.next': 'layout.next',
  'layout.previous': 'layout.previous',
  'chart.focus.left': 'chart.focus.left',
  'chart.focus.right': 'chart.focus.right',
  'chart.focus.up': 'chart.focus.up',
  'chart.focus.down': 'chart.focus.down',
  'chart.maximize.toggle': 'chart.maximize.toggle',
  'drawing.tool.eraser': 'drawing.tool.eraser',
  'drawing.tool.trendline': 'drawing.tool.reference.trend-line',
  'drawing.tool.ray': 'drawing.tool.reference.ray',
  'drawing.tool.extended-line': 'drawing.tool.reference.extended-line',
  'drawing.tool.arrow': 'drawing.tool.reference.arrow',
  'drawing.tool.horizontal-line': 'drawing.tool.reference.horizontal-line',
  'drawing.tool.horizontal-ray': 'drawing.tool.reference.horizontal-ray',
  'drawing.tool.vertical-line': 'drawing.tool.reference.vertical-line',
  'drawing.tool.cross-line': 'drawing.tool.reference.cross-line',
  'drawing.tool.parallel-channel': 'drawing.tool.reference.parallel-channel',
  'drawing.tool.regression-trend': 'drawing.tool.regression-channel',
  'drawing.tool.flat-top-bottom': 'drawing.tool.reference.flat-top-bottom',
  'drawing.tool.fib-retracement': 'drawing.tool.reference.fib-retracement',
  'drawing.tool.fib-extension':
    'drawing.tool.reference.trend-based-fib-extension',
  'drawing.tool.fib-time-zone': 'drawing.tool.reference.fib-time-zone',
  'drawing.tool.pitchfork': 'drawing.tool.reference.pitchfork',
  'drawing.tool.path': 'drawing.tool.reference.path',
  'drawing.tool.triangle': 'drawing.tool.reference.triangle',
  'drawing.tool.abcd': 'drawing.tool.reference.abcd-pattern',
  'drawing.tool.xabcd': 'drawing.tool.reference.xabcd-pattern',
  'drawing.tool.head-shoulders': 'drawing.tool.reference.head-and-shoulders',
  'drawing.tool.elliott-impulse': 'drawing.tool.reference.elliott-impulse',
  'drawing.tool.elliott-correction':
    'drawing.tool.reference.elliott-correction',
  'drawing.tool.elliott-triangle': 'drawing.tool.reference.elliott-triangle',
  'drawing.tool.long-position': 'drawing.tool.reference.long-position',
  'drawing.tool.short-position': 'drawing.tool.reference.short-position',
  'drawing.tool.anchored-vwap': 'drawing.tool.anchored-vwap',
  'drawing.tool.fixed-range-volume-profile':
    'drawing.tool.reference.fixed-range-volume-profile',
  'drawing.tool.anchored-volume-profile':
    'drawing.tool.reference.anchored-volume-profile',
  'drawing.tool.price-range': 'drawing.tool.reference.price-range',
  'drawing.tool.date-range': 'drawing.tool.reference.date-range',
  'drawing.tool.date-price-range':
    'drawing.tool.reference.date-and-price-range',
  'drawing.tool.rectangle': 'drawing.tool.reference.rectangle',
  'drawing.tool.ellipse': 'drawing.tool.reference.ellipse',
  'drawing.tool.brush': 'drawing.tool.reference.brush',
  'drawing.tool.highlighter': 'drawing.tool.reference.highlighter',
  'drawing.tool.text': 'drawing.tool.reference.text',
  'drawing.tool.callout': 'drawing.tool.reference.callout',
  'drawing.tool.price-label': 'drawing.tool.reference.price-label',
  'drawing.tool.arrow-up': 'drawing.tool.reference.arrow-mark-up',
  'drawing.tool.arrow-down': 'drawing.tool.reference.arrow-mark-down',
  'drawing.tool.measure': 'drawing.tool.measure',
  'drawing.tool.zoom': 'drawing.tool.zoom',
};

/**
 * Fixed Terminal keys outside the configurable keymap: normalized combo to
 * command id. The keymap takes precedence when a user gives one of these
 * combos to an action. None of them is a default chord of the contract:
 * Alt 1 to 9 belong to the workspace actions (as in OpenTern and
 * TradingView), so the grid layouts take Alt Shift 1, 2, 4 and 8, beside
 * the configurable next and previous layout keys (Alt PageDown, Alt
 * PageUp).
 */
export const TERMINAL_HOTKEYS: Readonly<Record<string, string>> = {
  'mod+k': 'palette.open',
  'shift+mod+z': 'drawing.redo',
  'escape': 'drawing.cancel',
  'delete': 'drawing.delete',
  'backspace': 'drawing.delete',
  'shift+alt+1': 'layout.1',
  'shift+alt+2': 'layout.2h',
  'shift+alt+4': 'layout.4',
  'shift+alt+8': 'layout.8',
  'alt+0': 'chart.fit',
  'alt+k': 'chart.replay.toggle',
  'alt+b': 'trading.buy',
  'alt+n': 'trading.sell',
};

/**
 * Lists the fixed Terminal keys of some commands.
 * @param ids Command ids owned by a feature.
 * @return `[combo, commandId]` pairs from `TERMINAL_HOTKEYS`.
 */
export function terminalHotkeysFor(
  ids: readonly string[]
): Array<[string, string]> {
  return Object.entries(TERMINAL_HOTKEYS).filter(([, id]) => ids.includes(id));
}

/** Saved overrides: stable action id to stored chord (`''` = unbound). */
export type KeymapOverrides = Readonly<Record<string, string>>;

/**
 * Reads saved overrides, keeping every string entry (also those of action
 * ids this version does not know) and dropping anything else.
 * @param value Parsed settings value.
 * @return Overrides.
 */
export function sanitizeKeymapOverrides(value: unknown): KeymapOverrides {
  if (!value || typeof value !== 'object' || Array.isArray(value)) return {};
  return Object.fromEntries(
    Object.entries(value).filter(
      (entry): entry is [string, string] => typeof entry[1] === 'string'
    )
  );
}

/** The shortcut an action has after overrides. */
export interface ResolvedShortcut {
  /** The action. */
  action: KeymapAction;
  /** Combo in effect, or null when unbound. */
  combo: string | null;
  /** Whether a valid override replaced the default. */
  overridden: boolean;
  /** Terminal command run, or null when the Terminal cannot run it yet. */
  command: string | null;
}

/** A saved override that was not applied. */
export interface OverrideIssue {
  /** Action id. */
  id: string;
  /** Saved value. */
  value: string;
  /** Why it was skipped. */
  reason: 'invalid' | 'not-assignable';
}

/** The keymap in effect. */
export interface ResolvedKeymap {
  /** Shortcuts in contract order. */
  shortcuts: readonly ResolvedShortcut[];
  /** Overrides of action ids this version does not know, kept for saving. */
  unknown: KeymapOverrides;
  /** Overrides that were skipped; their actions keep the default. */
  issues: readonly OverrideIssue[];
}

/** How the keymap is resolved for the window it runs in. */
export interface KeymapEnvironment {
  /**
   * Whether browser-reserved chords (Ctrl+T, Ctrl+W, Ctrl+Tab, ...) reach
   * the page, as in the desktop app; the actions then keep their defaults
   * instead of the Web alternatives.
   */
  keepsBrowserReservedKeys?: boolean;
}

/**
 * Applies saved overrides to the defaults the way the crate does: blank
 * means unbound, an unparsable or unassignable chord (other than the
 * action's own default) is skipped and reported, and an override equal to
 * the default is no override. Unbound defaults of browser-reserved actions
 * use their Web alternative, unless the window receives those chords.
 * @param overrides Saved overrides.
 * @param contract Keymap contract.
 * @param env Window facts (the desktop app keeps browser-reserved keys).
 * @return The keymap in effect.
 */
export function resolveKeymap(
  overrides: KeymapOverrides,
  contract: KeymapContract = DEFAULT_KEYMAP,
  env: KeymapEnvironment = {}
): ResolvedKeymap {
  const known = new Set(contract.actions.map(a => a.id));
  const issues: OverrideIssue[] = [];
  const shortcuts = contract.actions.map(action => {
    const command = ACTION_COMMANDS[action.id] ?? null;
    const fallback: ResolvedShortcut = {
      action,
      combo: env.keepsBrowserReservedKeys
        ? action.combo
        : webDefaultCombo(action),
      overridden: false,
      command,
    };
    if (!Object.hasOwn(overrides, action.id)) return fallback;
    const value = overrides[action.id] ?? '';
    if (!value.trim()) {
      return action.combo === null
        ? fallback
        : {action, combo: null, overridden: true, command};
    }
    const combo = chordToCombo(value, contract);
    if (combo === null) {
      issues.push({id: action.id, value, reason: 'invalid'});
      return fallback;
    }
    if (combo === action.combo) return fallback;
    if (!isAssignableCombo(combo, contract)) {
      issues.push({id: action.id, value, reason: 'not-assignable'});
      return fallback;
    }
    return {action, combo, overridden: true, command};
  });
  const unknown = Object.fromEntries(
    Object.entries(overrides).filter(([id]) => !known.has(id))
  );
  return {shortcuts, unknown, issues};
}

/**
 * Returns overrides with one action given a combo, or unbound with null.
 * Giving an action its default removes the override.
 * @param overrides Saved overrides.
 * @param actionId Stable action id.
 * @param combo Normalized combo, or null to unbind.
 * @param contract Keymap contract.
 * @return New overrides.
 * @throws `Error` for an unknown action or a combo that names no key.
 */
export function setShortcut(
  overrides: KeymapOverrides,
  actionId: string,
  combo: string | null,
  contract: KeymapContract = DEFAULT_KEYMAP
): KeymapOverrides {
  const action = contract.actions.find(a => a.id === actionId);
  if (!action) throw new Error(`Unknown keymap action: ${actionId}`);
  const next: Record<string, string> = {...overrides};
  if (combo === action.combo) {
    delete next[actionId];
    return next;
  }
  if (combo === null) {
    next[actionId] = '';
    return next;
  }
  const chord = comboToChord(combo, contract);
  if (chord === null) throw new Error(`Unknown key in ${combo}`);
  next[actionId] = chord;
  return next;
}

/**
 * Returns overrides with one action back on its default.
 * @param overrides Saved overrides.
 * @param actionId Stable action id.
 * @return New overrides.
 */
export function resetShortcut(
  overrides: KeymapOverrides,
  actionId: string
): KeymapOverrides {
  const next: Record<string, string> = {...overrides};
  delete next[actionId];
  return next;
}

/**
 * Returns the actions bound to a combo, the one that runs first: those the
 * user bound before those on their default, each group in contract order.
 * @param keymap Keymap in effect.
 * @param combo Normalized combo.
 * @return Shortcuts sharing the combo.
 */
export function shortcutsForCombo(
  keymap: ResolvedKeymap,
  combo: string
): ResolvedShortcut[] {
  const bound = keymap.shortcuts.filter(s => s.combo === combo);
  return [
    ...bound.filter(s => s.overridden),
    ...bound.filter(s => !s.overridden),
  ];
}

/** Several actions bound to one combo. */
export interface ShortcutConflict {
  /** The shared combo. */
  combo: string;
  /** The actions sharing it, the one that runs first. */
  actionIds: string[];
}

/**
 * Returns every combo bound to more than one action.
 * @param keymap Keymap in effect.
 * @return Conflicts in the order their first action appears.
 */
export function shortcutConflicts(keymap: ResolvedKeymap): ShortcutConflict[] {
  const combos = [
    ...new Set(
      keymap.shortcuts.flatMap(s => (s.combo === null ? [] : [s.combo]))
    ),
  ];
  return combos
    .map(combo => ({
      combo,
      actionIds: shortcutsForCombo(keymap, combo).map(s => s.action.id),
    }))
    .filter(conflict => conflict.actionIds.length > 1);
}

/**
 * Returns the configurable bindings the hotkey dispatcher uses: each combo
 * runs the command of the first action bound to it that the Terminal can
 * perform.
 * @param keymap Keymap in effect.
 * @return Map from combo to command id.
 */
export function keymapCommandBindings(
  keymap: ResolvedKeymap
): Map<string, string> {
  const bindings = new Map<string, string>();
  for (const shortcut of [
    ...keymap.shortcuts.filter(s => s.overridden),
    ...keymap.shortcuts.filter(s => !s.overridden),
  ]) {
    if (shortcut.combo && shortcut.command && !bindings.has(shortcut.combo)) {
      bindings.set(shortcut.combo, shortcut.command);
    }
  }
  return bindings;
}

/**
 * Returns the combo that runs a command: its keymap action's, else a fixed
 * Terminal key the keymap does not take.
 * @param keymap Keymap in effect.
 * @param commandId Terminal command id.
 * @return Combo, or null when no key runs the command.
 */
export function comboForCommand(
  keymap: ResolvedKeymap,
  commandId: string
): string | null {
  for (const [combo, id] of effectiveHotkeys(keymap)) {
    if (id === commandId) return combo;
  }
  return null;
}

/**
 * Returns every binding in effect: the keymap actions the Terminal can
 * perform, then the fixed Terminal keys they leave free.
 * @param keymap Keymap in effect.
 * @return Map from combo to command id.
 */
export function effectiveHotkeys(keymap: ResolvedKeymap): Map<string, string> {
  const bindings = keymapCommandBindings(keymap);
  for (const [combo, id] of Object.entries(TERMINAL_HOTKEYS)) {
    if (!bindings.has(combo)) bindings.set(combo, id);
  }
  return bindings;
}

/** A fixed key of a focus context that matched a key press. */
export interface ContextKeyMatch {
  /** Fixed command id, or null when the key runs an action. */
  command: string | null;
  /** Configurable action id, or null when the key runs a command. */
  action: string | null;
  /** Whether the key wins over global bindings or only fills in. */
  precedence: 'override' | 'fallback';
  /** Text the key typed (a digit or letter class), else null. */
  text: string | null;
}

/**
 * Finds the fixed key of a focus context (and its parents) that a key
 * press matches: an exact chord, a digit typed without modifiers
 * (`anyDigit`) or a letter typed without Ctrl/Cmd or Alt (`anyLetter`).
 * @param contract Keymap contract.
 * @param contextId Focus context, such as `chart`.
 * @param combo Normalized combo of the press (`comboFromEvent`).
 * @param key `KeyboardEvent.key`, the text the key types.
 * @return The first match, innermost context first, or null.
 */
export function matchContextKey(
  contract: KeymapContract,
  contextId: string,
  combo: string,
  key: string
): ContextKeyMatch | null {
  const parts = comboParts(combo);
  for (const binding of contextBindings(contract, contextId)) {
    let text: string | null = null;
    if (binding.pattern === 'exact') {
      if (binding.combo !== combo) continue;
    } else if (binding.pattern === 'anyDigit') {
      if (parts.mod || parts.alt || parts.shift || !/^[0-9]$/.test(key)) {
        continue;
      }
      text = key;
    } else {
      if (parts.mod || parts.alt || !/^\p{L}$/u.test(key)) continue;
      text = key;
    }
    return {
      command: binding.command,
      action: binding.action,
      precedence: binding.precedence,
      text,
    };
  }
  return null;
}

/**
 * Default key bindings of the Web Terminal: normalized combos (modifiers in
 * `shift`, `alt`, `mod` order, where `mod` is Ctrl or Cmd, then the
 * lowercase key) mapped to command ids, derived from the keymap contract
 * and the fixed Terminal keys.
 */
export const DEFAULT_HOTKEYS: Readonly<Record<string, string>> =
  Object.fromEntries(effectiveHotkeys(resolveKeymap({})));
