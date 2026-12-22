/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The framework-agnostic i18n core: the active-locale state
 * every formatter reads, the shared i18next instance non-React code
 * translates with, and the options every Joseph instance shares.
 *
 * Packages never import React: they read the active locale and the keys
 * from here. The react-i18next bindings live in apps/web.
 */

import i18next, {type i18n} from 'i18next';
import {
  DEFAULT_LOCALE,
  SHIPPED_LOCALE_IDS,
  localeIntlTag,
  type LocaleId,
} from './locales';
import {DEFAULT_NAMESPACE, RESOURCES} from './resources';

/** i18next options every Joseph instance shares. */
export interface I18nOptions {
  /** English source text is the key, so dots in copy stay literal. */
  keySeparator: false;
  /** Colons in copy stay literal too; namespaces bind per call (`ns`). */
  nsSeparator: false;
  /** The locale every string falls back to. */
  fallbackLng: string;
  /** The locale ids that ship resources. */
  supportedLngs: string[];
  /** React escapes interpolated values; i18next must not double-escape. */
  interpolation: {escapeValue: boolean};
}

/** i18next options every Joseph instance shares. */
export const I18N_OPTIONS: I18nOptions = {
  keySeparator: false,
  nsSeparator: false,
  fallbackLng: DEFAULT_LOCALE,
  supportedLngs: [...SHIPPED_LOCALE_IDS],
  interpolation: {escapeValue: false},
};

/** The locale the terminal renders in; module state, set by the app. */
let activeLocale: LocaleId = DEFAULT_LOCALE;

/** Listeners of active-locale changes. */
const listeners = new Set<(locale: LocaleId) => void>();

/** The shared instance for non-React consumers, created on first use. */
let shared: i18n | null = null;

/**
 * Creates an initialized i18next instance with the Joseph resources.
 * @param lng Language to open in; defaults to the active locale.
 * @return A new instance.
 */
export function createI18n(lng: string = activeLocale): i18n {
  const instance = i18next.createInstance();
  void instance.init({resources: RESOURCES, lng, ...I18N_OPTIONS});
  return instance;
}

/**
 * The shared instance non-React code translates with, created on first
 * use and kept on the active locale by `setActiveLocale`.
 * @return The shared instance.
 */
export function getSharedI18n(): i18n {
  shared ??= createI18n();
  return shared;
}

/**
 * Translates a key with the shared instance, for non-React code.
 * @param key English source text (the key).
 * @param namespace Namespace to read; the shell namespace by default.
 * @param vars Interpolation variables for `{{name}}` placeholders.
 * @return The translated text, or the key when it is missing.
 */
export function translate(
  key: string,
  namespace: string = DEFAULT_NAMESPACE,
  vars?: Record<string, unknown>
): string {
  return getSharedI18n().t(key, {ns: namespace, ...vars});
}

/**
 * Returns the locale the terminal renders in.
 * @return The active locale id.
 */
export function getActiveLocale(): LocaleId {
  return activeLocale;
}

/**
 * Sets the locale the terminal renders in: notifies listeners and moves
 * the shared instance with it, when one exists.
 * @param locale The locale to switch to.
 */
export function setActiveLocale(locale: LocaleId): void {
  if (locale === activeLocale) return;
  activeLocale = locale;
  for (const listener of [...listeners]) {
    listener(locale);
  }
  void shared?.changeLanguage(locale);
}

/**
 * Subscribes to active-locale changes (chart adapters re-apply labels,
 * the app keeps i18next and the document in step).
 * @param listener Called with the new locale on every change.
 * @return Disposer that removes the listener.
 */
export function onActiveLocaleChange(
  listener: (locale: LocaleId) => void
): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

/**
 * The `Intl` tag of the active locale, for `toLocaleString` and friends.
 * @return A BCP-47 tag such as `en-US` or `zh-TW`.
 */
export function getActiveIntlTag(): string {
  return localeIntlTag(activeLocale);
}
