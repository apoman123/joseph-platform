/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The keyboard shortcut settings: every keymap action listed,
 * recording with Esc and Delete, conflicts, browser-reserved alternatives,
 * reset, and overrides saved per browser and applied to the hotkeys.
 */

import {activeChart, DEFAULT_KEYMAP} from '@joseph/terminal-shell';
import {fireEvent, render, screen, within} from '@testing-library/react';
import {afterEach, beforeEach, describe, expect, it} from 'vitest';
import {composeFeatures} from '../composition/features';
import {createRuntime, type TerminalRuntime} from '../composition/runtime';
import {KeyboardShortcutsDialog} from './keyboard-shortcuts';
import {RuntimeProvider} from './runtime-context';

/** DEMO configuration (no backend). */
const DEMO = {
  marketApiUrl: null,
  marketWsUrl: null,
  executionApiUrl: null,
  executionWsUrl: null,
  devToken: null,
  demo: true,
};

/** Browser storage key of the saved overrides. */
const SETTINGS_KEY = 'joseph.settings.shell.keyboard';

/** Runtimes created by a test, deactivated after it. */
const runtimes: TerminalRuntime[] = [];

/**
 * Creates an activated DEMO runtime.
 * @return Runtime.
 */
async function startRuntime(): Promise<TerminalRuntime> {
  const runtime = createRuntime(composeFeatures, DEMO);
  runtimes.push(runtime);
  await runtime.registry.activateAll();
  return runtime;
}

/**
 * Opens the settings for a runtime.
 * @param runtime Runtime.
 * @return The settings dialog.
 */
function openSettings(runtime: TerminalRuntime): HTMLElement {
  render(
    <RuntimeProvider runtime={runtime}>
      <KeyboardShortcutsDialog />
    </RuntimeProvider>
  );
  return screen.getByTestId('keyboard-shortcuts');
}

/**
 * Returns the settings row of an action.
 * @param id Stable action id.
 * @return Row element.
 */
function row(id: string): HTMLElement {
  return screen.getByTestId(`shortcut-${id}`);
}

/**
 * Starts recording a new shortcut for an action.
 * @param id Stable action id.
 * @return The focused recorder.
 */
function record(id: string): HTMLElement {
  fireEvent.click(
    within(row(id)).getByRole('button', {name: /^Change shortcut/})
  );
  const recorder = screen.getByTestId('shortcut-recorder');
  expect(recorder).toHaveFocus();
  return recorder;
}

beforeEach(() => {
  localStorage.clear();
});

afterEach(() => {
  for (const runtime of runtimes.splice(0)) {
    runtime.registry.deactivateAll();
  }
  localStorage.clear();
});

describe('keyboard shortcut settings', () => {
  it('lists all 73 actions by category, marking those not available', async () => {
    const runtime = await startRuntime();
    runtime.keyboardSettings.set(true);
    const dialog = openSettings(runtime);
    const listed = [...dialog.querySelectorAll('[data-action-id]')].map(
      element => element.getAttribute('data-action-id')
    );
    expect(listed).toHaveLength(73);
    expect(listed).toEqual(DEFAULT_KEYMAP.actions.map(a => a.id));
    for (const category of DEFAULT_KEYMAP.categories) {
      expect(
        within(dialog).getByRole('heading', {name: category.title})
      ).toBeInTheDocument();
    }
    expect(within(row('alert.create')).getByText('Unavailable')).toBeVisible();
    expect(within(row('chart.scale.log')).queryByText('Unavailable')).toBe(
      null
    );
    expect(
      within(row('alert.create')).getByRole('button', {
        name: /^Change shortcut/,
      })
    ).toBeDisabled();
    expect(
      within(row('drawing.tool.trendline')).getByText('Alt+T')
    ).toBeVisible();
    expect(within(row('drawing.tool.abcd')).getByText('None')).toBeVisible();
  });

  it('shows the Web alternative of browser-reserved defaults', async () => {
    const runtime = await startRuntime();
    runtime.keyboardSettings.set(true);
    openSettings(runtime);
    const workspaceNew = row('workspace.new');
    expect(workspaceNew).toHaveTextContent(
      'The browser keeps Ctrl+T; the Terminal uses Ctrl+Alt+N here by default.'
    );
    expect(within(workspaceNew).getByText('Ctrl+Alt+N')).toBeVisible();
    expect(row('drawing.tool.trendline')).not.toHaveTextContent(
      'The browser keeps'
    );
  });

  it('records a shortcut, saves it and applies it to the hotkeys', async () => {
    const runtime = await startRuntime();
    runtime.keyboardSettings.set(true);
    openSettings(runtime);
    const recorder = record('chart.scale.log');
    // Modifier presses alone wait for the key.
    fireEvent.keyDown(recorder, {key: 'Alt', altKey: true});
    expect(screen.getByTestId('shortcut-recorder')).toBeInTheDocument();
    fireEvent.keyDown(recorder, {key: '≈', code: 'KeyX', altKey: true});
    expect(screen.queryByTestId('shortcut-recorder')).toBe(null);
    expect(runtime.keymap.get()).toEqual({'chart.scale.log': 'Alt X'});
    expect(JSON.parse(localStorage.getItem(SETTINGS_KEY) ?? 'null')).toEqual({
      version: 1,
      value: {'chart.scale.log': 'Alt X'},
    });
    const logRow = row('chart.scale.log');
    expect(within(logRow).getByText('Alt+X')).toBeVisible();
    expect(within(logRow).getByText('Changed')).toBeVisible();
    // The new key runs the command; the old one no longer does.
    const handled = runtime.hotkeys.handle({
      key: 'x',
      code: 'KeyX',
      altKey: true,
      shiftKey: false,
      ctrlKey: false,
      metaKey: false,
      target: document.body,
    });
    expect(handled).toBe(true);
    expect(activeChart(runtime.workspace.get()).price_scale).toBe('log');
    expect(runtime.hotkeys.bindings().get('alt+l')).toBe(undefined);
  });

  it('cancels with Esc, clears with Delete and refuses typing keys', async () => {
    const runtime = await startRuntime();
    runtime.keyboardSettings.set(true);
    openSettings(runtime);
    let recorder = record('drawing.tool.ray');
    fireEvent.keyDown(recorder, {key: 'Escape'});
    expect(screen.queryByTestId('shortcut-recorder')).toBe(null);
    expect(runtime.keymap.get()).toEqual({});
    // Esc on the recorder does not close the settings.
    expect(runtime.keyboardSettings.get()).toBe(true);
    recorder = record('drawing.tool.ray');
    fireEvent.keyDown(recorder, {key: 't', code: 'KeyT'});
    expect(
      within(row('drawing.tool.ray')).getByRole('alert')
    ).toHaveTextContent('T types text or has a fixed job');
    expect(screen.getByTestId('shortcut-recorder')).toBeInTheDocument();
    fireEvent.keyDown(recorder, {key: 'Delete'});
    expect(runtime.keymap.get()).toEqual({'drawing.tool.ray': ''});
    expect(within(row('drawing.tool.ray')).getByText('None')).toBeVisible();
  });

  it('warns about conflicts and resets one or all shortcuts', async () => {
    const runtime = await startRuntime();
    runtime.keyboardSettings.set(true);
    openSettings(runtime);
    fireEvent.keyDown(record('chart.scale.log'), {
      key: 't',
      code: 'KeyT',
      altKey: true,
    });
    expect(row('chart.scale.log')).toHaveTextContent(
      'Alt+T is also set for Trend line.'
    );
    expect(row('drawing.tool.trendline')).toHaveTextContent(
      'Alt+T is also set for Logarithmic scale. Logarithmic scale runs instead.'
    );
    fireEvent.keyDown(record('chart.scale.percent'), {
      key: 'k',
      code: 'KeyK',
      altKey: true,
    });
    expect(row('chart.scale.percent')).toHaveTextContent(
      'It replaces the Terminal key for'
    );
    fireEvent.click(
      within(row('chart.scale.log')).getByRole('button', {
        name: /^Reset shortcut/,
      })
    );
    expect(runtime.keymap.get()).toEqual({'chart.scale.percent': 'Alt K'});
    expect(row('drawing.tool.trendline')).not.toHaveTextContent('also set');
    fireEvent.click(screen.getByRole('button', {name: 'Reset all'}));
    expect(runtime.keymap.get()).toEqual({});
    expect(screen.getByRole('button', {name: 'Reset all'})).toBeDisabled();
  });

  it('closes with Esc outside the recorder', async () => {
    const runtime = await startRuntime();
    runtime.keyboardSettings.set(true);
    const dialog = openSettings(runtime);
    fireEvent.keyDown(within(dialog).getByRole('searchbox'), {key: 'Escape'});
    expect(runtime.keyboardSettings.get()).toBe(false);
  });
});

describe('saved shortcut overrides', () => {
  it('round-trip through browser storage, keeping unknown action ids', async () => {
    localStorage.setItem(
      SETTINGS_KEY,
      JSON.stringify({
        version: 1,
        value: {'future.action': 'Alt F9', 'drawing.tool.ray': 'Alt F3'},
      })
    );
    const first = await startRuntime();
    expect(first.keymap.get()).toEqual({
      'future.action': 'Alt F9',
      'drawing.tool.ray': 'Alt F3',
    });
    expect(first.hotkeys.bindings().get('alt+f3')).toBe('drawing.tool.ray');
    first.keymap.update(current => ({...current, 'chart.scale.log': 'Alt X'}));
    first.registry.deactivateAll();
    const second = await startRuntime();
    expect(second.keymap.get()).toEqual({
      'future.action': 'Alt F9',
      'drawing.tool.ray': 'Alt F3',
      'chart.scale.log': 'Alt X',
    });
    expect(second.hotkeys.bindings().get('alt+x')).toBe('chart.scale.log');
  });

  it('ignores a damaged settings entry', async () => {
    localStorage.setItem(SETTINGS_KEY, JSON.stringify({version: 1, value: 7}));
    const runtime = await startRuntime();
    expect(runtime.keymap.get()).toEqual({});
    expect(runtime.hotkeys.bindings().get('alt+t')).toBe(
      'drawing.tool.trendline'
    );
  });
});
