/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Keeps the hotkeys drawing tools advertise in their manifests
 * (and the toolbar prints) in agreement with the keys the terminal binds.
 */

import {normalizeCombo} from '@joseph/feature-registry';
import {DEFAULT_HOTKEYS} from '@joseph/terminal-shell';
import {describe, expect, it} from 'vitest';
import {composeFeatures} from '../../composition/features';
import {createRuntime} from '../../composition/runtime';

/** DEMO configuration (no backend). */
const DEMO = {
  marketApiUrl: null,
  marketWsUrl: null,
  executionApiUrl: null,
  executionWsUrl: null,
  devToken: null,
  demo: true,
};

/** Command-id prefix of the drawing tool commands. */
const TOOL_COMMAND = 'drawing.tool.';

describe('drawing tool hotkeys', () => {
  it('match the default key bindings in both directions', async () => {
    const runtime = createRuntime(composeFeatures, DEMO);
    await runtime.registry.activateAll();
    const tools = runtime.tools.list();
    const advertised = Object.fromEntries(
      tools
        .filter(tool => tool.manifest.hotkey)
        .map(tool => [
          normalizeCombo(tool.manifest.hotkey ?? ''),
          `${TOOL_COMMAND}${tool.manifest.id}`,
        ])
    );
    const bound = Object.fromEntries(
      Object.entries(DEFAULT_HOTKEYS).filter(([, command]) =>
        command.startsWith(TOOL_COMMAND)
      )
    );
    expect(advertised).toEqual(bound);
    // Every advertised combo reaches its tool, not another command.
    for (const [combo, command] of Object.entries(advertised)) {
      expect(DEFAULT_HOTKEYS[combo]).toBe(command);
    }
    runtime.registry.deactivateAll();
  });

  it('keeps upstream parity: Alt+M overview, Alt+Shift+M measure', () => {
    expect(DEFAULT_HOTKEYS[normalizeCombo('alt+m')]).toBe(
      'market.overview.toggle'
    );
    expect(DEFAULT_HOTKEYS[normalizeCombo('alt+shift+m')]).toBe(
      `${TOOL_COMMAND}price-range`
    );
  });
});
