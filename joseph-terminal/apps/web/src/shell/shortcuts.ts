/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Shortcut labels for menus and tooltips, following the
 * keymap in effect (defaults plus the user's overrides).
 */

import {
  comboLabel,
  effectiveHotkeys,
  resolveKeymap,
  type KeymapEnvironment,
  type KeymapOverrides,
} from '@joseph/terminal-shell';
import {useMemo} from 'react';
import {useStore} from './react-bindings';
import {useRuntime} from './runtime-context';

/**
 * Returns whether the browser runs on macOS or iOS, where Ctrl/Cmd shows as
 * Cmd and Alt as Option.
 * @return False outside a browser.
 */
export function isMacPlatform(): boolean {
  return (
    typeof navigator !== 'undefined' &&
    /Mac|iPhone|iPad/.test(navigator.userAgent)
  );
}

/**
 * Returns the shortcut label of every command a key runs.
 * @param overrides Saved keymap overrides.
 * @param mac Whether to use macOS modifier names.
 * @param env Window facts (the desktop app keeps browser-reserved keys).
 * @return Map from command id to a label such as `Alt+Shift+R`.
 */
export function commandShortcutLabels(
  overrides: KeymapOverrides,
  mac: boolean,
  env: KeymapEnvironment = {}
): Map<string, string> {
  const labels = new Map<string, string>();
  for (const [combo, id] of effectiveHotkeys(
    resolveKeymap(overrides, undefined, env)
  )) {
    if (!labels.has(id)) labels.set(id, comboLabel(combo, mac));
  }
  return labels;
}

/**
 * Subscribes to the keymap and returns a lookup of shortcut labels.
 * @return Function giving a command's shortcut label, or undefined when no
 *     key runs it.
 */
export function useShortcutLabels(): (commandId: string) => string | undefined {
  const runtime = useRuntime();
  const overrides = useStore(runtime.keymap);
  const labels = useMemo(
    () => commandShortcutLabels(overrides, isMacPlatform(), runtime.keymapEnv),
    [overrides, runtime]
  );
  return (commandId: string) => labels.get(commandId);
}

/**
 * Returns a tooltip naming a command's shortcut.
 * @param title Tooltip text.
 * @param shortcut Shortcut label, if the command has one.
 * @return `title (shortcut)`, or the title alone.
 */
export function withShortcut(title: string, shortcut?: string): string {
  return shortcut ? `${title} (${shortcut})` : title;
}
