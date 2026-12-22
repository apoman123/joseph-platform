/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The React-side i18n bootstrap: initializes the global
 * i18next instance that `react-i18next` reads, keeps it on the active
 * locale, and applies a resolved locale to the document (the `<html lang>`
 * attribute and the cookie page metadata reads).
 */

import i18next from 'i18next';
import {initReactI18next} from 'react-i18next';
import {
  I18N_OPTIONS,
  LOCALE_COOKIE_KEY,
  RESOURCES,
  getActiveLocale,
  onActiveLocaleChange,
  type LocaleId,
} from '@joseph/i18n';

/** Whether the global instance was initialized (once per window). */
let initialized = false;

/**
 * Initializes the global i18next instance with the Joseph resources and
 * the React bindings, then keeps it on the active locale. Repeated calls
 * are no-ops after the first; the runtime calls it once per window.
 */
export function initAppI18n(): void {
  if (initialized) return;
  initialized = true;
  void i18next.use(initReactI18next).init({
    resources: RESOURCES,
    lng: getActiveLocale(),
    ...I18N_OPTIONS,
  });
  onActiveLocaleChange(locale => {
    void i18next.changeLanguage(locale);
  });
}

/**
 * The system language tags a `system` preference resolves against.
 * @return Tags, most preferred first; empty outside a browser.
 */
export function systemLanguageTags(): readonly string[] {
  if (typeof navigator === 'undefined') return [];
  const tags = navigator.languages ? [...navigator.languages] : [];
  if (navigator.language && !tags.includes(navigator.language)) {
    tags.push(navigator.language);
  }
  return tags;
}

/**
 * Applies a resolved locale to the document: the `<html lang>` attribute
 * and the cookie page metadata reads. No-ops outside a browser.
 * @param locale The resolved locale.
 */
export function applyDocumentLocale(locale: LocaleId): void {
  if (typeof document === 'undefined') return;
  document.documentElement.lang = locale;
  document.cookie = `${LOCALE_COOKIE_KEY}=${locale};path=/;max-age=31536000;samesite=lax`;
}
