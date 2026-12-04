/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The hotkey dispatcher's focus priority: IME composition,
 * shortcut recording, text fields and modal dialogs, the keymap layer over
 * fixed keys, and one command per key.
 */

import {afterEach, describe, expect, it, vi} from 'vitest';
import {
  comboFromEvent,
  createCommandRegistry,
  createHotkeyRegistry,
  focusScopeOf,
  type KeyEventLike,
} from './registries';

/**
 * Builds a keydown event.
 * @param key Key value.
 * @param init Modifiers, code, composition flags and target.
 * @return Event subset.
 */
function press(key: string, init: Partial<KeyEventLike> = {}): KeyEventLike {
  return {
    key,
    shiftKey: false,
    altKey: false,
    ctrlKey: false,
    metaKey: false,
    target: null,
    ...init,
  };
}

/**
 * Creates a dispatcher with spied commands `a`, `b` and `cancel`.
 * @return Dispatcher and the spies by command id.
 */
function setup() {
  const commands = createCommandRegistry();
  const runs = {a: vi.fn(), b: vi.fn(), cancel: vi.fn()};
  for (const [id, run] of Object.entries(runs)) {
    commands.register({id, title: id, run});
  }
  return {hotkeys: createHotkeyRegistry(commands), runs, commands};
}

/**
 * Adds an element to the page.
 * @param tag Tag name.
 * @param attributes Attributes to set.
 * @param parent Parent element.
 * @return The element, attached.
 */
function mount(
  tag: string,
  attributes: Record<string, string> = {},
  parent: HTMLElement = document.body
): HTMLElement {
  const element = document.createElement(tag);
  for (const [name, value] of Object.entries(attributes)) {
    element.setAttribute(name, value);
  }
  parent.append(element);
  return element;
}

/**
 * Adds a modal dialog with a button inside.
 * @param attributes Attributes of the button.
 * @return The button.
 */
function dialogButton(attributes: Record<string, string> = {}): HTMLElement {
  const dialog = mount('div', {'role': 'dialog', 'aria-modal': 'true'});
  return mount('button', attributes, dialog);
}

afterEach(() => {
  document.body.replaceChildren();
});

describe('hotkey dispatch', () => {
  it('reads Alt combos from the physical key and spells plus', () => {
    // On macOS Option+T types a dagger; the code still says KeyT.
    expect(comboFromEvent(press('†', {altKey: true, code: 'KeyT'}))).toBe(
      'alt+t'
    );
    expect(
      comboFromEvent(press('!', {altKey: true, shiftKey: true, code: 'Digit1'}))
    ).toBe('shift+alt+1');
    expect(comboFromEvent(press('+', {ctrlKey: true}))).toBe('mod+plus');
    expect(comboFromEvent(press('a', {code: 'KeyQ'}))).toBe('a');
  });

  it('lets the keymap layer win over fixed keys, one command per key', async () => {
    const {hotkeys, runs} = setup();
    hotkeys.bind('alt+t', 'b');
    hotkeys.setKeymap(new Map([['alt+t', 'a']]));
    expect(hotkeys.handle(press('t', {altKey: true}))).toBe(true);
    await Promise.resolve();
    expect(runs.a).toHaveBeenCalledTimes(1);
    expect(runs.b).not.toHaveBeenCalled();
    expect(hotkeys.bindings().get('alt+t')).toBe('a');
    expect(hotkeys.fixed().get('alt+t')).toBe('b');
    // Without the keymap entry the fixed key runs again.
    hotkeys.setKeymap(new Map());
    expect(hotkeys.handle(press('t', {altKey: true}))).toBe(true);
    await Promise.resolve();
    expect(runs.b).toHaveBeenCalledTimes(1);
  });

  it('skips bindings whose command is not registered', async () => {
    const {hotkeys, runs} = setup();
    hotkeys.bind('alt+x', 'b');
    hotkeys.setKeymap(new Map([['alt+x', 'gone']]));
    expect(hotkeys.handle(press('x', {altKey: true}))).toBe(true);
    await Promise.resolve();
    expect(runs.b).toHaveBeenCalledTimes(1);
    hotkeys.setKeymap(new Map([['alt+y', 'gone']]));
    expect(hotkeys.handle(press('y', {altKey: true}))).toBe(false);
  });

  it('never fires during IME composition', () => {
    const {hotkeys, runs} = setup();
    hotkeys.setKeymap(new Map([['alt+t', 'a']]));
    hotkeys.bind('escape', 'cancel');
    const composing = [
      press('t', {altKey: true, isComposing: true}),
      press('Process', {altKey: true}),
      press('t', {altKey: true, keyCode: 229}),
      press('Escape', {isComposing: true}),
    ];
    for (const event of composing) {
      expect(focusScopeOf(event)).toBe('composition');
      expect(hotkeys.handle(event)).toBe(false);
    }
    expect(runs.a).not.toHaveBeenCalled();
    expect(runs.cancel).not.toHaveBeenCalled();
  });

  it('keeps global actions out of text fields and dialogs', async () => {
    const {hotkeys, runs} = setup();
    hotkeys.setKeymap(new Map([['alt+t', 'a']]));
    hotkeys.bind('mod+k', 'b');
    hotkeys.bind('escape', 'cancel');
    const input = mount('input');
    const textarea = mount('textarea');
    const editable = mount('div', {contenteditable: 'true'});
    // jsdom does not compute `isContentEditable`.
    Object.defineProperty(editable, 'isContentEditable', {value: true});
    const inDialog = dialogButton();
    for (const target of [input, textarea, editable, inDialog]) {
      expect(hotkeys.handle(press('t', {altKey: true, target}))).toBe(false);
      expect(hotkeys.handle(press('k', {ctrlKey: true, target}))).toBe(false);
    }
    expect(focusScopeOf(press('t', {target: input}))).toBe('text');
    expect(focusScopeOf(press('t', {target: inDialog}))).toBe('dialog');
    // Esc still reaches the fixed cancel key.
    expect(hotkeys.handle(press('Escape', {target: input}))).toBe(true);
    await Promise.resolve();
    expect(runs.a).not.toHaveBeenCalled();
    expect(runs.b).not.toHaveBeenCalled();
    expect(runs.cancel).toHaveBeenCalledTimes(1);
  });

  it('leaves every key to a shortcut recorder', () => {
    const {hotkeys, runs} = setup();
    hotkeys.bind('escape', 'cancel');
    hotkeys.setKeymap(new Map([['alt+t', 'a']]));
    const recorder = dialogButton({'data-shortcut-recorder': ''});
    expect(focusScopeOf(press('t', {target: recorder}))).toBe('recording');
    expect(hotkeys.handle(press('t', {altKey: true, target: recorder}))).toBe(
      false
    );
    expect(hotkeys.handle(press('Escape', {target: recorder}))).toBe(false);
    expect(runs.a).not.toHaveBeenCalled();
    expect(runs.cancel).not.toHaveBeenCalled();
  });

  it('runs global actions from the page body', () => {
    const {hotkeys} = setup();
    hotkeys.setKeymap(new Map([['alt+t', 'a']]));
    expect(focusScopeOf(press('t', {target: document.body}))).toBe('global');
    expect(
      hotkeys.handle(press('t', {altKey: true, target: document.body}))
    ).toBe(true);
  });
});
