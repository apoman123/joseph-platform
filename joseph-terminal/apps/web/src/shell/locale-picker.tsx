/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The language picker: a top-bar popover choosing the
 * interface language — `System first` (follow the browser) or a fixed
 * locale. Minimal wave-0 seam in the existing top-bar area; the unified
 * settings page moves it under Settings → General when that work lands.
 */

'use client';
import type {ReactElement} from 'react';
import {useTranslation} from 'react-i18next';
import {Languages} from 'lucide-react';
import {
  SHIPPED_LOCALES,
  SHIPPED_LOCALE_IDS,
  type LocalePreference,
} from '@joseph/i18n';
import {Popover} from './popover';
import {useRuntime} from './runtime-context';
import {useStore} from './react-bindings';

/** One language picker option. */
interface LocaleOption {
  /** Preference value the option sets. */
  value: LocalePreference;
  /** Visible label: a translatable phrase, or a locale endonym. */
  label: string;
}

/**
 * Renders the language picker trigger and its options. Picking an option
 * saves the preference (the runtime persists it and applies the resolved
 * locale to the document before the next paint of any re-render).
 * @return Popover element.
 */
export function LocalePicker(): ReactElement {
  const runtime = useRuntime();
  const preference = useStore(runtime.locale);
  const {t} = useTranslation('shell');
  const options: LocaleOption[] = [
    {value: 'system', label: t('System first')},
    ...SHIPPED_LOCALE_IDS.map((id): LocaleOption => ({
      value: id,
      label: SHIPPED_LOCALES.find(locale => locale.id === id)?.nativeName ?? id,
    })),
  ];
  return (
    <Popover
      label={<Languages size={16} aria-hidden="true" />}
      ariaLabel={t('Language')}
      triggerLabel={t('Language')}
      alignRight
      testId="locale-picker"
    >
      {close => (
        <div className="j-menu" role="group" aria-label={t('Language')}>
          {options.map(option => (
            <button
              key={option.value}
              type="button"
              className="j-menu__item"
              aria-pressed={preference === option.value}
              data-testid={`locale-option-${option.value}`}
              onClick={() => {
                runtime.locale.set(option.value);
                close();
              }}
            >
              {option.label}
            </button>
          ))}
        </div>
      )}
    </Popover>
  );
}
