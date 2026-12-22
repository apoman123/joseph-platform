/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Locale-aware short date names for chart axis labels: the
 * weekday and month names come from the active locale's `Intl` formatters
 * (cached per locale tag), never from a fixed English list. The formatters
 * read `UTC`, so a wall-clock instant encoded as a UTC date formats as-is.
 */

import {getActiveIntlTag} from '@joseph/i18n';

/** Cached formatters, keyed by the locale tag they were built for. */
let cache: {
  tag: string;
  weekdays: Intl.DateTimeFormat;
  months: Intl.DateTimeFormat;
} | null = null;

/**
 * Returns the cached weekday and month short-name formatters of the
 * active locale, rebuilding them when the locale changes.
 * @return The UTC formatters for weekday and month short names.
 */
export function dateNameFormatters(): {
  weekdays: Intl.DateTimeFormat;
  months: Intl.DateTimeFormat;
} {
  const tag = getActiveIntlTag();
  if (!cache || cache.tag !== tag) {
    cache = {
      tag,
      weekdays: new Intl.DateTimeFormat(tag, {
        weekday: 'short',
        timeZone: 'UTC',
      }),
      months: new Intl.DateTimeFormat(tag, {month: 'short', timeZone: 'UTC'}),
    };
  }
  return cache;
}

/**
 * Returns the localized short weekday name of a UTC-encoded date.
 * @param date Date whose UTC fields are the wall-clock fields.
 * @return Short weekday name such as `Mon`.
 */
export function weekdayName(date: Date): string {
  return dateNameFormatters().weekdays.format(date);
}

/**
 * Returns the localized short month name of a UTC-encoded date.
 * @param date Date whose UTC fields are the wall-clock fields.
 * @return Short month name such as `Nov`.
 */
export function monthName(date: Date): string {
  return dateNameFormatters().months.format(date);
}
