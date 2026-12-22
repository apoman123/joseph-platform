/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The translation bundles and the pure lookup helpers.
 *
 * Key policy (OpenTern's proven model): the English source text IS the
 * key, so extraction tools emit `t("English source")` calls and copy
 * edits surface as stale keys instead of silent misses. The wave-0
 * bundles are skeletons: a handful of representative keys per area that
 * prove the pipeline; the extraction waves replace them with real copy.
 */

import en from '../locales/en.json';
import zhTw from '../locales/zh-TW.json';
import {DEFAULT_LOCALE} from './locales';

/** Translation namespaces, one per product area (the layout the waves fill). */
export const NAMESPACES = [
  'shell',
  'features-trading',
  'features-other',
  'packages',
  'desktop',
  'agent',
] as const;

/** The namespace `translate` and the picker read by default. */
export const DEFAULT_NAMESPACE = 'shell';

/** Translation bundles by locale id, for the i18next `resources` option. */
export const RESOURCES: Record<
  string,
  Record<string, Record<string, string>>
> = {
  en,
  'zh-TW': zhTw,
};

/**
 * Looks a key up in a locale's resources without an i18next instance, for
 * server rendering (page metadata) and code that must not depend on the
 * instance lifecycle. Falls back to the source locale, then the key.
 * @param locale Locale to read, or any id.
 * @param namespace Namespace to read.
 * @param key English source text (the key).
 * @return The translated text, the source-locale text, or the key.
 */
export function translateFor(
  locale: string,
  namespace: string,
  key: string
): string {
  const found = RESOURCES[locale]?.[namespace]?.[key];
  if (typeof found === 'string') return found;
  const fallback = RESOURCES[DEFAULT_LOCALE]?.[namespace]?.[key];
  return typeof fallback === 'string' ? fallback : key;
}
