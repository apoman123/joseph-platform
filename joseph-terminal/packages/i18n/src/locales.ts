/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The locale registry: every language the terminal plans to
 * offer, the ones that ship resources today, and the pure helpers that
 * resolve a system language list or a stored preference to a locale id.
 */

/** One locale the terminal can offer. */
export interface LocaleDefinition {
  /**
   * BCP-47 language id: the i18next language, the value saved under
   * `joseph.locale` and the `<html lang>` value.
   */
  id: string;
  /** Name in English, for lists that name locales in English. */
  englishName: string;
  /** Name in the locale's own script (the endonym), for pickers. */
  nativeName: string;
  /** BCP-47 tag passed to `Intl` for number and date formatting. */
  intlTag: string;
  /** Whether translation resources ship in this build. */
  shipped: boolean;
}

/**
 * Every locale the terminal plans to offer: OpenTern's set plus Joseph's
 * own Traditional Chinese. `shipped` marks the ones whose resources exist
 * in this build; wave 0 ships the pipeline with the source and the first
 * target, and the extraction waves fill the rest in.
 */
export const LOCALES: readonly LocaleDefinition[] = [
  {
    id: 'en',
    englishName: 'English',
    nativeName: 'English',
    intlTag: 'en-US',
    shipped: true,
  },
  {
    id: 'de',
    englishName: 'German',
    nativeName: 'Deutsch',
    intlTag: 'de-DE',
    shipped: false,
  },
  {
    id: 'es',
    englishName: 'Spanish',
    nativeName: 'Español',
    intlTag: 'es-ES',
    shipped: false,
  },
  {
    id: 'fr',
    englishName: 'French',
    nativeName: 'Français',
    intlTag: 'fr-FR',
    shipped: false,
  },
  {
    id: 'pt-BR',
    englishName: 'Portuguese (Brazil)',
    nativeName: 'Português (Brasil)',
    intlTag: 'pt-BR',
    shipped: false,
  },
  {
    id: 'sv',
    englishName: 'Swedish',
    nativeName: 'Svenska',
    intlTag: 'sv-SE',
    shipped: false,
  },
  {
    id: 'ru',
    englishName: 'Russian',
    nativeName: 'Русский',
    intlTag: 'ru-RU',
    shipped: false,
  },
  {
    id: 'hi',
    englishName: 'Hindi',
    nativeName: 'हिन्दी',
    intlTag: 'hi-IN',
    shipped: false,
  },
  {
    id: 'ja',
    englishName: 'Japanese',
    nativeName: '日本語',
    intlTag: 'ja-JP',
    shipped: false,
  },
  {
    id: 'zh-Hans',
    englishName: 'Chinese (Simplified)',
    nativeName: '中文（简体）',
    intlTag: 'zh-Hans',
    shipped: false,
  },
  {
    id: 'zh-TW',
    englishName: 'Traditional Chinese',
    nativeName: '繁體中文',
    intlTag: 'zh-TW',
    shipped: true,
  },
];

/** The locale ids that ship resources in this build (wave 0: en + zh-TW). */
export const SHIPPED_LOCALE_IDS = ['en', 'zh-TW'] as const;

/** A locale id that ships resources in this build. */
export type LocaleId = (typeof SHIPPED_LOCALE_IDS)[number];

/** A language preference: follow the system, or a fixed locale. */
export type LocalePreference = 'system' | LocaleId;

/** The locale every string falls back to; English source text is the keys. */
export const DEFAULT_LOCALE: LocaleId = 'en';

/** Storage key of the saved language preference (the `joseph.theme` precedent). */
export const LOCALE_STORAGE_KEY = 'joseph.locale';

/**
 * Cookie key mirroring the resolved locale, so server-rendered page
 * metadata can localise. The picker and the locale boot script write it.
 */
export const LOCALE_COOKIE_KEY = 'joseph.locale';

/** Registry entries keyed by id, built once. */
const BY_ID: ReadonlyMap<string, LocaleDefinition> = new Map(
  LOCALES.map(locale => [locale.id, locale])
);

/** The shipped locale definitions, in registry order (for pickers). */
export const SHIPPED_LOCALES: readonly LocaleDefinition[] = LOCALES.filter(
  locale => locale.shipped
);

/**
 * True when `value` is a locale id that ships resources in this build.
 * @param value Text read from storage, a cookie or the registry.
 * @return True for a shipped locale id.
 */
export function isLocaleId(value: string): value is LocaleId {
  return (SHIPPED_LOCALE_IDS as readonly string[]).includes(value);
}

/**
 * Parses a stored language preference: a shipped locale id, or `system`
 * for anything else (missing, legacy or corrupt).
 * @param raw Stored text, or null when nothing was saved.
 * @return The preference.
 */
export function parseLocalePreference(raw: string | null): LocalePreference {
  if (raw !== null && isLocaleId(raw)) return raw;
  return 'system';
}

/**
 * Resolves the locale a list of system language tags maps to. Exact tags
 * win first (in tag order), then primary subtags (`en-GB` finds `en`,
 * `zh` finds the one shipped zh locale), then the source locale. When a
 * second zh locale ships, `zh` needs script refinement here.
 * @param tags System language tags, most preferred first.
 * @return A shipped locale id.
 */
export function resolveSystemLocale(tags: readonly string[]): LocaleId {
  const lowered = tags
    .map(tag => tag.trim().toLowerCase())
    .filter(tag => tag.length > 0);
  for (const tag of lowered) {
    for (const id of SHIPPED_LOCALE_IDS) {
      if (tag === id.toLowerCase()) return id;
    }
  }
  for (const tag of lowered) {
    const primary = tag.split('-')[0] ?? '';
    for (const id of SHIPPED_LOCALE_IDS) {
      if (primary === id.split('-')[0]) return id;
    }
  }
  return DEFAULT_LOCALE;
}

/**
 * The `Intl` tag of a locale, for `toLocaleString` and friends. The
 * source locale formats as `en-US`, matching the terminal's historic
 * hardcode, so pinning the locale to English keeps output byte-identical.
 * @param locale Locale id.
 * @return A BCP-47 tag such as `en-US` or `zh-TW`.
 */
export function localeIntlTag(locale: LocaleId): string {
  return BY_ID.get(locale)?.intlTag ?? 'en-US';
}
