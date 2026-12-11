/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The chart's contextual keys (the keymap contract's `chart`
 * focus context): ← and → step one bar, `/` opens the indicators, a digit
 * opens the interval prompt with it, and a letter opens symbol search when
 * a feature offers it. They apply when no field, dialog or overview has
 * focus, and arrows are left to widgets that move with them (tabs, menus,
 * lists, splitters).
 */

import {
  comboFromEvent,
  focusScopeOf,
  type KeyEventLike,
} from '@joseph/feature-registry';
import {DEFAULT_KEYMAP, matchContextKey} from '@joseph/terminal-shell';

/** Elements whose own arrow keys win over the chart's. */
const ARROW_WIDGETS = [
  'select',
  '[role="tab"]',
  '[role="tablist"]',
  '[role="menu"]',
  '[role="menuitem"]',
  '[role="menuitemradio"]',
  '[role="menuitemcheckbox"]',
  '[role="option"]',
  '[role="listbox"]',
  '[role="slider"]',
  '[role="separator"]',
  '[role="tree"]',
  '[role="treeitem"]',
  '[role="grid"]',
  '[role="radiogroup"]',
  '[role="radio"]',
  '[role="spinbutton"]',
].join(',');

/** A contextual key's command and its argument. */
export interface ChartKeyCommand {
  /** Command id, such as `chart.pan.backward`. */
  command: string;
  /** `{text}` for typed digits and letters, else undefined. */
  args?: {text: string};
}

/**
 * Returns whether an element (or one of its ancestors) matches a selector.
 * @param target Event target.
 * @param selector CSS selector.
 * @return False outside the DOM.
 */
function within(target: EventTarget | null, selector: string): boolean {
  const element = target as {closest?: (s: string) => unknown} | null;
  return typeof element?.closest === 'function' && !!element.closest(selector);
}

/**
 * Resolves a key press against the chart's contextual keys.
 * @param event Keyboard event the configurable keymap did not take.
 * @return Command to run, or null when the key is not one of them here.
 */
export function chartKeyCommand(event: KeyEventLike): ChartKeyCommand | null {
  if (focusScopeOf(event) !== 'global') return null;
  if (within(event.target, '.terminal__overview')) return null;
  if (event.key.startsWith('Arrow') && within(event.target, ARROW_WIDGETS)) {
    return null;
  }
  const match = matchContextKey(
    DEFAULT_KEYMAP,
    'chart',
    comboFromEvent(event),
    event.key
  );
  if (!match?.command) return null;
  return match.text === null
    ? {command: match.command}
    : {command: match.command, args: {text: match.text}};
}
