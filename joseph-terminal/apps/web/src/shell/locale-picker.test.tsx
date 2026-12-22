/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Component tests of the language picker: the options list
 * (System first plus the shipped locales, in their endonyms), saving the
 * pick, applying the resolved locale to the document and the system
 * preference (jsdom).
 */

import {fireEvent, render, screen} from '@testing-library/react';
import {describe, expect, it} from 'vitest';
import {composeFeatures} from '../composition/features';
import {createRuntime, type TerminalRuntime} from '../composition/runtime';
import {LocalePicker} from './locale-picker';
import {RuntimeProvider} from './runtime-context';

/** DEMO configuration. */
const DEMO = {
  marketApiUrl: null,
  marketWsUrl: null,
  executionApiUrl: null,
  executionWsUrl: null,
  devToken: null,
  demo: true,
};

/**
 * Creates a DEMO runtime and renders the picker above it.
 * @return The runtime whose locale the picker edits.
 */
async function setup(): Promise<TerminalRuntime> {
  window.localStorage.clear();
  const runtime = createRuntime(composeFeatures, DEMO);
  await runtime.registry.activateAll();
  render(
    <RuntimeProvider runtime={runtime}>
      <LocalePicker />
    </RuntimeProvider>
  );
  return runtime;
}

describe('LocalePicker', () => {
  it('lists System first and every shipped locale', async () => {
    await setup();
    fireEvent.click(screen.getByTestId('locale-picker'));
    expect(screen.getByTestId('locale-option-system')).toBeInTheDocument();
    expect(screen.getByTestId('locale-option-en')).toHaveTextContent('English');
    expect(screen.getByTestId('locale-option-zh-TW')).toHaveTextContent(
      '繁體中文'
    );
  });

  it('saves the pick, applies it to the document and persists it', async () => {
    const runtime = await setup();
    fireEvent.click(screen.getByTestId('locale-picker'));
    fireEvent.click(screen.getByTestId('locale-option-zh-TW'));
    expect(runtime.locale.get()).toBe('zh-TW');
    expect(window.localStorage.getItem('joseph.locale')).toBe('zh-TW');
    expect(document.documentElement.lang).toBe('zh-TW');
  });

  it('restores the system preference', async () => {
    const runtime = await setup();
    runtime.locale.set('zh-TW');
    fireEvent.click(screen.getByTestId('locale-picker'));
    fireEvent.click(screen.getByTestId('locale-option-system'));
    expect(runtime.locale.get()).toBe('system');
    expect(window.localStorage.getItem('joseph.locale')).toBe('system');
    // jsdom reports en-US, so the resolved locale follows the system.
    expect(document.documentElement.lang).toBe('en');
  });
});
