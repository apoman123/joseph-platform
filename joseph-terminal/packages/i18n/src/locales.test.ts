/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Tests for the locale registry and the pure resolution
 * helpers: the registry stays honest about what ships, system tags and
 * stored preferences resolve deterministically, and the source locale
 * formats as `en-US` so pinned-English output stays byte-identical.
 */

import {describe, expect, it} from 'vitest';
import {
  DEFAULT_LOCALE,
  LOCALES,
  LOCALE_STORAGE_KEY,
  SHIPPED_LOCALES,
  SHIPPED_LOCALE_IDS,
  isLocaleId,
  localeIntlTag,
  parseLocalePreference,
  resolveSystemLocale,
} from './index';

describe('locale registry', () => {
  it('lists every planned locale and marks the shipped ones', () => {
    expect(LOCALES).toHaveLength(11);
    const shipped = LOCALES.filter(locale => locale.shipped).map(
      locale => locale.id
    );
    expect(shipped).toEqual([...SHIPPED_LOCALE_IDS]);
    expect(SHIPPED_LOCALES.map(locale => locale.id)).toEqual([
      ...SHIPPED_LOCALE_IDS,
    ]);
  });

  it('names every locale in English and in its own script', () => {
    for (const locale of LOCALES) {
      expect(locale.englishName.length).toBeGreaterThan(0);
      expect(locale.nativeName.length).toBeGreaterThan(0);
      expect(locale.intlTag.length).toBeGreaterThan(0);
    }
  });

  it('formats the source locale as en-US', () => {
    expect(localeIntlTag('en')).toBe('en-US');
    expect(localeIntlTag('zh-TW')).toBe('zh-TW');
  });

  it('saves the preference under joseph.locale', () => {
    expect(LOCALE_STORAGE_KEY).toBe('joseph.locale');
  });
});

describe('resolveSystemLocale', () => {
  it('matches exact tags, ignoring case', () => {
    expect(resolveSystemLocale(['zh-TW'])).toBe('zh-TW');
    expect(resolveSystemLocale(['ZH-tw'])).toBe('zh-TW');
  });

  it('prefers earlier tags', () => {
    expect(resolveSystemLocale(['fr-FR', 'en-US'])).toBe('en');
  });

  it('falls back to the primary subtag', () => {
    expect(resolveSystemLocale(['en-GB'])).toBe('en');
    expect(resolveSystemLocale(['zh'])).toBe('zh-TW');
    expect(resolveSystemLocale(['zh-Hant'])).toBe('zh-TW');
  });

  it('falls back to the source locale', () => {
    expect(resolveSystemLocale(['de-DE'])).toBe(DEFAULT_LOCALE);
    expect(resolveSystemLocale([])).toBe(DEFAULT_LOCALE);
    expect(resolveSystemLocale(['', '  '])).toBe(DEFAULT_LOCALE);
  });
});

describe('parseLocalePreference', () => {
  it('accepts shipped locale ids', () => {
    expect(parseLocalePreference('zh-TW')).toBe('zh-TW');
    expect(parseLocalePreference('en')).toBe('en');
  });

  it('defaults to system for anything else', () => {
    expect(parseLocalePreference(null)).toBe('system');
    expect(parseLocalePreference('')).toBe('system');
    expect(parseLocalePreference('de')).toBe('system');
    expect(parseLocalePreference('SYSTEM')).toBe('system');
  });
});

describe('isLocaleId', () => {
  it('recognizes shipped ids only', () => {
    expect(isLocaleId('en')).toBe(true);
    expect(isLocaleId('zh-TW')).toBe(true);
    expect(isLocaleId('de')).toBe(false);
  });
});
