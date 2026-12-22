/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Tests for the framework-agnostic core: the active-locale
 * state and its listeners, and the translation pipeline proving the wave-0
 * bundles (en source + zh-TW target) resolve through i18next.
 */

import {type i18n} from 'i18next';
import {describe, expect, it} from 'vitest';
import {
  createI18n,
  getActiveIntlTag,
  getActiveLocale,
  getSharedI18n,
  onActiveLocaleChange,
  setActiveLocale,
  translate,
} from './index';

/**
 * Waits (bounded) for an instance initialized with bundled resources to
 * become ready.
 * @param instance Instance to wait for.
 */
async function waitForInit(instance: i18n): Promise<void> {
  for (let tick = 0; tick < 10 && !instance.isInitialized; tick += 1) {
    await new Promise(resolve => setTimeout(resolve, 0));
  }
}

describe('active locale state', () => {
  it('defaults to the source locale', () => {
    expect(getActiveLocale()).toBe('en');
    expect(getActiveIntlTag()).toBe('en-US');
  });

  it('notifies listeners and moves the Intl tag', () => {
    const seen: string[] = [];
    const dispose = onActiveLocaleChange(locale => seen.push(locale));
    setActiveLocale('zh-TW');
    expect(getActiveLocale()).toBe('zh-TW');
    expect(getActiveIntlTag()).toBe('zh-TW');
    expect(seen).toEqual(['zh-TW']);
    setActiveLocale('en');
    expect(seen).toEqual(['zh-TW', 'en']);
    dispose();
    setActiveLocale('zh-TW');
    setActiveLocale('en');
    expect(seen).toEqual(['zh-TW', 'en']);
  });
});

describe('translation pipeline', () => {
  it('translates the source locale into the target', async () => {
    const instance = createI18n('zh-TW');
    await waitForInit(instance);
    expect(instance.t('System first', {ns: 'shell'})).toBe('系統優先');
    expect(instance.t('Language', {ns: 'shell'})).toBe('語言');
  });

  it('falls back to the key for text outside the bundles', async () => {
    const instance = createI18n('zh-TW');
    await waitForInit(instance);
    expect(instance.t('Not in the bundle', {ns: 'shell'})).toBe(
      'Not in the bundle'
    );
  });

  it('translates through the shared instance', async () => {
    setActiveLocale('zh-TW');
    await waitForInit(getSharedI18n());
    expect(translate('System first')).toBe('系統優先');
    setActiveLocale('en');
    await waitForInit(getSharedI18n());
    expect(translate('System first')).toBe('System first');
  });
});
