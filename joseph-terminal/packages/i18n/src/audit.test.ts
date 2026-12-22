/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The key-parity audits the extraction waves lean on: every
 * target locale carries exactly the source locale's keys, every locale
 * defines every namespace, and the source locale maps every key to itself
 * (English source text is the key). These run in CI with the unit suites.
 */

import {describe, expect, it} from 'vitest';
import {
  DEFAULT_LOCALE,
  NAMESPACES,
  RESOURCES,
  SHIPPED_LOCALES,
  missingKeys,
  staleKeys,
} from './index';

describe('locale key audits', () => {
  it('gives every target locale exactly the source keys', () => {
    for (const locale of SHIPPED_LOCALES) {
      if (locale.id === DEFAULT_LOCALE) continue;
      expect(missingKeys(locale.id)).toEqual([]);
      expect(staleKeys(locale.id)).toEqual([]);
    }
  });

  it('defines every namespace in every locale', () => {
    for (const locale of SHIPPED_LOCALES) {
      const bundle = RESOURCES[locale.id];
      expect(bundle).toBeDefined();
      for (const namespace of NAMESPACES) {
        expect(Object.keys(bundle?.[namespace] ?? {})).not.toHaveLength(0);
      }
    }
  });

  it('maps every source key to itself', () => {
    const source = RESOURCES[DEFAULT_LOCALE];
    for (const namespace of NAMESPACES) {
      const entries = source?.[namespace] ?? {};
      for (const [key, value] of Object.entries(entries)) {
        expect(value).toBe(key);
      }
    }
  });

  it('never leaves an empty translation', () => {
    for (const locale of SHIPPED_LOCALES) {
      const bundle = RESOURCES[locale.id];
      for (const namespace of NAMESPACES) {
        for (const value of Object.values(bundle?.[namespace] ?? {})) {
          expect(value.trim().length).toBeGreaterThan(0);
        }
      }
    }
  });
});
