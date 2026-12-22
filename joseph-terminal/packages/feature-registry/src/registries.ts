/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Host-side registries: commands, hotkeys, slots, events,
 * settings and chart overlay layers.
 */

import type {OverlayLayer} from '@joseph/chart-core';
import type {InstrumentId, Timeframe} from '@joseph/contracts';
import {readJson, writeJson, type KeyValueStorage} from './storage';
import {createStore, type Disposer, type ReadableStore} from './store';
import type {
  ChartLayerRegistry,
  CommandRegistry,
  CommandSpec,
  EventBus,
  FeatureSettingsStore,
  HotkeyRegistry,
  SlotContribution,
  SlotRegistry,
  UiSlot,
} from './types';

/**
 * Creates a command registry.
 * @return Command registry.
 */
export function createCommandRegistry(): CommandRegistry {
  const commands = new Map<string, CommandSpec>();
  return {
    register(command) {
      if (commands.has(command.id)) {
        throw new Error(`Command already registered: ${command.id}`);
      }
      commands.set(command.id, command);
      return () => {
        if (commands.get(command.id) === command) commands.delete(command.id);
      };
    },
    async execute(id, args) {
      const command = commands.get(id);
      if (!command) throw new Error(`Unknown command: ${id}`);
      await command.run(args);
    },
    list() {
      return [...commands.values()].sort((a, b) =>
        a.title.localeCompare(b.title)
      );
    },
  };
}

/** Modifier order used by normalized combos. */
const MODIFIERS = ['shift', 'alt', 'mod'] as const;

/**
 * Normalizes a combo such as `Ctrl+Shift+Z` to `shift+mod+z`.
 *
 * Case and spaces around `+` are ignored; `ctrl`, `control`, `meta`, `cmd`,
 * `command` and `mod` map to `mod`, `option` to `alt`, and `esc` to
 * `escape`. Modifiers come first in the order shift, alt, mod; if several
 * non-modifier keys are given, the last one wins.
 * @param combo Human-entered combo.
 * @return Canonical combo.
 */
export function normalizeCombo(combo: string): string {
  const parts = combo
    .toLowerCase()
    .split('+')
    .map(part => part.trim())
    .filter(Boolean);
  const mods = new Set<string>();
  let key = '';
  for (const part of parts) {
    if (['ctrl', 'control', 'meta', 'cmd', 'command', 'mod'].includes(part)) {
      mods.add('mod');
    } else if (part === 'option' || part === 'alt') {
      mods.add('alt');
    } else if (part === 'shift') {
      mods.add('shift');
    } else {
      key = part === 'esc' ? 'escape' : part;
    }
  }
  return [...MODIFIERS.filter(mod => mods.has(mod)), key].join('+');
}

/** Keyboard event subset used for combo detection. */
export interface KeyEventLike {
  /** Key value. */
  key: string;
  /**
   * Physical key (`KeyA`, `Digit7`, ...), when known; read for Alt combos,
   * whose `key` is a symbol on macOS.
   */
  code?: string;
  /** Shift pressed. */
  shiftKey: boolean;
  /** Alt pressed. */
  altKey: boolean;
  /** Ctrl pressed. */
  ctrlKey: boolean;
  /** Meta pressed. */
  metaKey: boolean;
  /** Whether an input method editor is composing text. */
  isComposing?: boolean;
  /** Legacy key code; 229 while an input method editor handles the key. */
  keyCode?: number;
  /** Event target. */
  target: EventTarget | null;
}

/**
 * Returns the key name a physical letter or digit key stands for.
 * @param code DOM `KeyboardEvent.code`, such as `KeyT` or `Digit7`.
 * @return Lowercase letter or digit, or null for any other code.
 */
function codeKey(code: string | undefined): string | null {
  const match = /^(?:Key([A-Z])|Digit([0-9]))$/.exec(code ?? '');
  if (!match) return null;
  return (match[1] ?? match[2] ?? '').toLowerCase() || null;
}

/**
 * Converts a keyboard event to a normalized combo.
 *
 * With Alt held, a letter or digit key is read from `code`: on macOS
 * Option turns `t` into `†`, and Shift turns digits into symbols. The `+`
 * key is spelled `plus`, since `+` joins the parts of a combo.
 * @param event Keyboard event; Ctrl and Meta both count as `mod`.
 * @return Canonical combo, with the space bar as `space`.
 */
export function comboFromEvent(event: KeyEventLike): string {
  const parts: string[] = [];
  if (event.shiftKey) parts.push('shift');
  if (event.altKey) parts.push('alt');
  if (event.ctrlKey || event.metaKey) parts.push('mod');
  const key = event.key.toLowerCase();
  const physical = event.altKey ? codeKey(event.code) : null;
  parts.push(physical ?? (key === ' ' ? 'space' : key === '+' ? 'plus' : key));
  return normalizeCombo(parts.join('+'));
}

/**
 * Returns whether a keyboard event target is a text-entry element.
 * @param target Event target.
 * @return True for inputs, textareas, selects and contenteditable nodes.
 */
export function isTypingTarget(target: EventTarget | null): boolean {
  if (!target || typeof target !== 'object') return false;
  // Duck-typed rather than `instanceof HTMLElement`, so the check also works
  // with plain test objects and outside a DOM realm.
  const element = target as {
    tagName?: string;
    isContentEditable?: boolean;
  };
  const tag = element.tagName?.toLowerCase();
  return (
    tag === 'input' ||
    tag === 'textarea' ||
    tag === 'select' ||
    element.isContentEditable === true
  );
}

/**
 * Where keyboard focus is, for hotkey dispatch:
 *
 * - `composition`: an input method editor is composing text; every key
 *   belongs to it.
 * - `recording`: a shortcut recorder (`[data-shortcut-recorder]`) waits for
 *   keys; it handles them itself.
 * - `text`: a text field; keys type, only Esc reaches the Terminal.
 * - `dialog`: a modal dialog; only Esc reaches the Terminal.
 * - `global`: anything else; every binding applies.
 */
export type FocusScope =
  'composition' | 'recording' | 'text' | 'dialog' | 'global';

/**
 * Returns whether `target` sits inside an element matching `selector`.
 * @param target Event target.
 * @param selector CSS selector.
 * @return False for targets that are not elements.
 */
function within(target: EventTarget | null, selector: string): boolean {
  // Duck-typed like `isTypingTarget`.
  const element = target as {closest?: (query: string) => unknown} | null;
  return typeof element?.closest === 'function'
    ? element.closest(selector) != null
    : false;
}

/**
 * Returns the focus scope a keyboard event happens in.
 * @param event Keyboard event.
 * @return Innermost scope: composition, then recording, text, dialog and
 *     global.
 */
export function focusScopeOf(event: KeyEventLike): FocusScope {
  if (
    event.isComposing === true ||
    event.key === 'Process' ||
    event.keyCode === 229
  ) {
    return 'composition';
  }
  if (within(event.target, '[data-shortcut-recorder]')) return 'recording';
  if (isTypingTarget(event.target)) return 'text';
  if (within(event.target, '[role="dialog"][aria-modal="true"]')) {
    return 'dialog';
  }
  return 'global';
}

/** Hotkey registry that can be driven by DOM keydown events. */
export interface HotkeyHost extends HotkeyRegistry {
  /**
   * Handles a keydown event; at most one command runs.
   * @param event Keyboard event.
   * @return True when a binding started its command (callers should then
   *     call `preventDefault`).
   */
  handle(event: KeyEventLike): boolean;
  /**
   * Replaces the configurable keymap layer, which takes precedence over
   * the fixed bindings made with `bind`.
   * @param bindings Map from normalized combo to command id.
   */
  setKeymap(bindings: ReadonlyMap<string, string>): void;
  /**
   * Lists the bindings in effect: the keymap layer, then the fixed
   * bindings whose combo the keymap does not take.
   * @return Map from normalized combo to command id.
   */
  bindings(): ReadonlyMap<string, string>;
  /**
   * Lists the fixed bindings made with `bind`.
   * @return Live read-only map from normalized combo to command id.
   */
  fixed(): ReadonlyMap<string, string>;
}

/**
 * Creates a hotkey registry bound to a command registry.
 *
 * A key runs at most one command. During IME composition and while a
 * shortcut is recorded nothing runs; in text fields and modal dialogs only
 * a fixed `escape` binding runs. Elsewhere the keymap layer wins over the
 * fixed bindings, and a binding whose command is not registered (its
 * feature is off) lets the next one have the key.
 * @param commands Command registry used to execute bindings.
 * @return Hotkey host.
 */
export function createHotkeyRegistry(commands: CommandRegistry): HotkeyHost {
  const fixed = new Map<string, string>();
  let keymap: ReadonlyMap<string, string> = new Map();
  /**
   * Starts a registered command.
   * @param commandId Command id, if any.
   * @return True when the command exists and was started.
   */
  function run(commandId: string | undefined): boolean {
    if (!commandId || !commands.list().some(c => c.id === commandId)) {
      return false;
    }
    // Keydown handling is synchronous and has no one to report to; a
    // failing command must not become an unhandled rejection.
    void commands.execute(commandId).catch(() => undefined);
    return true;
  }
  return {
    bind(combo, commandId) {
      const normalized = normalizeCombo(combo);
      if (fixed.has(normalized)) {
        throw new Error(`Hotkey already bound: ${normalized}`);
      }
      fixed.set(normalized, commandId);
      return () => {
        if (fixed.get(normalized) === commandId) fixed.delete(normalized);
      };
    },
    handle(event) {
      const scope = focusScopeOf(event);
      if (scope === 'composition' || scope === 'recording') return false;
      const combo = comboFromEvent(event);
      if (scope !== 'global') {
        return combo === 'escape' && run(fixed.get(combo));
      }
      return run(keymap.get(combo)) || run(fixed.get(combo));
    },
    setKeymap(bindings) {
      keymap = new Map(bindings);
    },
    bindings() {
      const merged = new Map(keymap);
      for (const [combo, commandId] of fixed) {
        if (!merged.has(combo)) merged.set(combo, commandId);
      }
      return merged;
    },
    fixed() {
      return fixed;
    },
  };
}

/**
 * Creates a slot registry.
 * @return Slot registry.
 */
export function createSlotRegistry<TView>(): SlotRegistry<TView> {
  const stores = new Map<
    UiSlot,
    ReturnType<typeof createStore<ReadonlyArray<SlotContribution<TView>>>>
  >();
  const storeFor = (slot: UiSlot) => {
    let store = stores.get(slot);
    if (!store) {
      store = createStore<ReadonlyArray<SlotContribution<TView>>>([]);
      stores.set(slot, store);
    }
    return store;
  };
  return {
    contribute(slot, contribution) {
      const store = storeFor(slot);
      if (store.get().some(item => item.id === contribution.id)) {
        throw new Error(`Duplicate contribution ${contribution.id} in ${slot}`);
      }
      store.update(items =>
        [...items, contribution].sort(
          (a, b) => a.order - b.order || a.id.localeCompare(b.id)
        )
      );
      return () => {
        // Ids are unique within a slot, and `setBadge` may have
        // replaced the stored object, so the disposer matches by id.
        store.update(items =>
          items.filter(item => item.id !== contribution.id)
        );
      };
    },
    observe(slot) {
      return storeFor(slot);
    },
    setBadge(slot, id, badge) {
      const store = storeFor(slot);
      store.update(items => {
        if (!items.some(item => item.id === id)) return items;
        return items.map(item =>
          item.id === id ? {...item, badge: badge ?? undefined} : item
        );
      });
    },
  };
}

/**
 * Creates a typed event bus. Handler errors are isolated.
 * @return Event bus.
 */
export function createEventBus(): EventBus {
  // Handlers of every event type share one map, so they are stored with an
  // erased payload type; `on` files each under its own type, which makes the
  // casts in `emit` and `on` safe.
  const handlers = new Map<string, Set<(payload: never) => void>>();
  return {
    emit(type, payload) {
      for (const handler of [...(handlers.get(type) ?? [])]) {
        try {
          (handler as (value: typeof payload) => void)(payload);
        } catch {
          // One faulty subscriber must not break the others.
        }
      }
    },
    on(type, handler) {
      let set = handlers.get(type);
      if (!set) {
        set = new Set();
        handlers.set(type, set);
      }
      const typed = handler as (payload: never) => void;
      set.add(typed);
      return () => {
        set?.delete(typed);
      };
    },
  };
}

/** Stored settings envelope. */
interface SettingsEnvelope {
  /** Settings schema version. */
  version: number;
  /** Settings value. */
  value: unknown;
}

/**
 * Creates a versioned per-feature settings store.
 *
 * Settings live under the key `joseph.settings.<featureId>` as a
 * `{version, value}` envelope.
 * @param storage Storage port.
 * @param featureId Owning feature id.
 * @param version Current settings schema version.
 * @return Settings store.
 */
export function createSettingsStore(
  storage: KeyValueStorage,
  featureId: string,
  version: number
): FeatureSettingsStore {
  const key = `joseph.settings.${featureId}`;
  return {
    read<T>(fallback: T, migrate?: (stored: unknown, from: number) => T): T {
      const stored = readJson(storage, key) as SettingsEnvelope | null;
      if (!stored || typeof stored !== 'object' || !('version' in stored)) {
        return fallback;
      }
      if (stored.version === version) return stored.value as T;
      if (migrate && stored.version < version) {
        try {
          const migrated = migrate(stored.value, stored.version);
          writeJson(storage, key, {version, value: migrated});
          return migrated;
        } catch {
          return fallback;
        }
      }
      return fallback;
    },
    write<T>(value: T): void {
      writeJson(storage, key, {version, value});
    },
  };
}

/** Identity of a mounted chart passed to layer providers. */
export interface ChartIdentity {
  /** Chart id. */
  chartId: string;
  /** Instrument on the chart. */
  instrumentId: InstrumentId;
  /** Timeframe on the chart. */
  timeframe: Timeframe;
  /**
   * Replay point-in-time (UTC ms) when the chart is in bar replay; layers
   * must then show only what the backend knew at that time.
   */
  atMs?: number | null;
}

/** Overlay layer provider registered by a feature. */
export type ChartLayerProvider = (
  chart: ChartIdentity
) => ReadableStore<OverlayLayer | null>;

/** Host view of the chart layer registry. */
export interface ChartLayerHost extends ChartLayerRegistry {
  /** Registered providers (observable). */
  readonly providers: ReadableStore<readonly ChartLayerProvider[]>;
}

/**
 * Creates a chart layer registry.
 * @return Chart layer host; providers are kept in registration order.
 */
export function createChartLayerRegistry(): ChartLayerHost {
  const providers = createStore<readonly ChartLayerProvider[]>([]);
  return {
    providers,
    register(provider): Disposer {
      providers.update(items => [...items, provider]);
      return () => {
        providers.update(items => items.filter(item => item !== provider));
      };
    },
  };
}
