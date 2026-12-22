/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Public API of `@joseph/i18n`: the locale registry, the
 * translation bundles, the framework-agnostic core and the key audits.
 */

export {
  DEFAULT_LOCALE,
  LOCALES,
  LOCALE_COOKIE_KEY,
  LOCALE_STORAGE_KEY,
  SHIPPED_LOCALES,
  SHIPPED_LOCALE_IDS,
  isLocaleId,
  localeIntlTag,
  parseLocalePreference,
  resolveSystemLocale,
  type LocaleDefinition,
  type LocaleId,
  type LocalePreference,
} from './locales';
export {
  DEFAULT_NAMESPACE,
  NAMESPACES,
  RESOURCES,
  translateFor,
} from './resources';
export {
  I18N_OPTIONS,
  createI18n,
  getActiveIntlTag,
  getActiveLocale,
  getSharedI18n,
  onActiveLocaleChange,
  setActiveLocale,
  translate,
  type I18nOptions,
} from './core';
export {listKeys, missingKeys, staleKeys, type AuditGap} from './audit';
