/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The key-parity audits the extraction waves lean on:
 * missing keys (copy the target lost), stale keys (copy edits the source
 * renamed) and the source-locale identity rule (English text is the key).
 */

import {DEFAULT_LOCALE, type LocaleId} from './locales';
import {RESOURCES} from './resources';

/** One key gap between two locales. */
export interface AuditGap {
  /** Namespace of the key. */
  namespace: string;
  /** English source text (the key). */
  key: string;
}

/**
 * Lists every `namespace`/`key` pair of a locale's resources, sorted.
 * @param locale Locale id to list.
 * @return The pairs; empty for an unknown locale.
 */
export function listKeys(locale: string): AuditGap[] {
  const bundle = RESOURCES[locale];
  const out: AuditGap[] = [];
  if (!bundle) return out;
  for (const namespace of Object.keys(bundle).sort()) {
    const entries = bundle[namespace];
    if (!entries) continue;
    for (const key of Object.keys(entries).sort()) {
      out.push({namespace, key});
    }
  }
  return out;
}

/**
 * Keys present in the source locale but missing from `locale`: copy the
 * extraction waves must add before the locale can ship.
 * @param locale Target locale id.
 * @param source Source locale id; English by default.
 * @return The missing pairs, sorted.
 */
export function missingKeys(
  locale: string,
  source: LocaleId = DEFAULT_LOCALE
): AuditGap[] {
  const have = new Set(
    listKeys(locale).map(gap => `${gap.namespace}\u0000${gap.key}`)
  );
  return listKeys(source).filter(
    gap => !have.has(`${gap.namespace}\u0000${gap.key}`)
  );
}

/**
 * Keys present in `locale` but no longer in the source locale: copy-edit
 * churn the target keeps carrying. The audit that mitigates the key
 * policy's churn cost (a renamed English string orphans its translations).
 * @param locale Target locale id.
 * @param source Source locale id; English by default.
 * @return The stale pairs, sorted.
 */
export function staleKeys(
  locale: string,
  source: LocaleId = DEFAULT_LOCALE
): AuditGap[] {
  const have = new Set(
    listKeys(source).map(gap => `${gap.namespace}\u0000${gap.key}`)
  );
  return listKeys(locale).filter(
    gap => !have.has(`${gap.namespace}\u0000${gap.key}`)
  );
}
