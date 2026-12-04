/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Keeps the keymap's drawing tool actions pointed at tool
 * commands the Terminal registers, so every tool shortcut (and the toolbar
 * hint naming it) reaches its tool.
 */

import {
  ACTION_COMMANDS,
  DEFAULT_HOTKEYS,
  DEFAULT_KEYMAP,
} from '@joseph/terminal-shell';
import {describe, expect, it} from 'vitest';
import {composeFeatures} from '../../composition/features';
import {createRuntime} from '../../composition/runtime';
import {commandShortcutLabels} from '../../shell/shortcuts';

/** DEMO configuration (no backend). */
const DEMO = {
  marketApiUrl: null,
  marketWsUrl: null,
  executionApiUrl: null,
  executionWsUrl: null,
  devToken: null,
  demo: true,
};

describe('drawing tool hotkeys', () => {
  it('map every available keymap action to a registered command', async () => {
    const runtime = createRuntime(composeFeatures, DEMO);
    await runtime.registry.activateAll();
    const registered = new Set(runtime.commands.list().map(c => c.id));
    for (const [actionId, commandId] of Object.entries(ACTION_COMMANDS)) {
      expect(registered.has(commandId), `${actionId} -> ${commandId}`).toBe(
        true
      );
    }
    // Every tool action the Terminal can run arms a registered tool.
    const tools = new Set(
      runtime.tools.list().map(tool => `drawing.tool.${tool.manifest.id}`)
    );
    for (const action of DEFAULT_KEYMAP.actions) {
      const command = ACTION_COMMANDS[action.id];
      if (action.category === 'drawing-tools' && command) {
        expect(tools.has(command), action.id).toBe(true);
      }
    }
    runtime.registry.deactivateAll();
  });

  it('keeps upstream parity: Alt+M overview, Alt+Shift+Q price range', () => {
    expect(DEFAULT_HOTKEYS['alt+m']).toBe('market.overview.toggle');
    expect(DEFAULT_HOTKEYS['shift+alt+q']).toBe('drawing.tool.price-range');
    const labels = commandShortcutLabels({}, false);
    expect(labels.get('drawing.tool.trendline')).toBe('Alt+T');
    expect(labels.get('drawing.tool.rectangle')).toBe('Alt+Shift+R');
    expect(labels.get('drawing.tool.price-range')).toBe('Alt+Shift+Q');
    // A user override moves the hint with the key.
    const moved = commandShortcutLabels(
      {'drawing.tool.trendline': 'Alt F2'},
      true
    );
    expect(moved.get('drawing.tool.trendline')).toBe('Option+F2');
  });
});
