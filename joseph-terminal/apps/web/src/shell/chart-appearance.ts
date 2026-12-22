/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Turns a chart's settings into what the chart port draws:
 * the appearance (theme colours under the user's colours of that theme),
 * the time zone of the time axis, and large numbers in the market's style
 * (millions or lakhs and crores).
 */

import {
  defaultAppearance,
  type ChartAppearance,
  type ChartTheme,
} from '@joseph/chart-core';
import type {BarCalendar, ChartSettings} from '@joseph/contracts';
import {
  resolveChartSettings,
  themeColors,
  type ChartThemeName,
} from '@joseph/terminal-shell';
import {translate} from '@joseph/i18n';
import type {MarketGroup} from './markets';

/**
 * Builds the chart appearance of some settings.
 * @param settings Stored chart settings, or undefined for the defaults.
 * @param theme Theme colours from the design tokens.
 * @param themeName Theme shown, whose user colours apply.
 * @param watermark Watermark text (symbol and interval); shown only when
 *     the settings turn the watermark on.
 * @return Appearance.
 */
export function appearanceFor(
  settings: ChartSettings | undefined,
  theme: ChartTheme,
  themeName: ChartThemeName,
  watermark: string
): ChartAppearance {
  const s = resolveChartSettings(settings);
  const user = themeColors(settings, themeName);
  const base = defaultAppearance(theme);
  const up = user.up ?? base.colors.up;
  const down = user.down ?? base.colors.down;
  const background = user.background ?? base.colors.background;
  return {
    colors: {
      up,
      down,
      borderUp: user.border_up ?? up,
      borderDown: user.border_down ?? down,
      wickUp: user.wick_up ?? up,
      wickDown: user.wick_down ?? down,
      line: user.line ?? base.colors.line,
      background,
      backgroundBottom:
        s.canvas.background === 'gradient'
          ? (user.background_bottom ?? theme.grid)
          : null,
      gridVert: user.grid_vert ?? base.colors.gridVert,
      gridHorz: user.grid_horz ?? base.colors.gridHorz,
      crosshair: user.crosshair ?? base.colors.crosshair,
      text: user.scale_text ?? base.colors.text,
      border: user.scale_lines ?? base.colors.border,
      watermark: user.watermark ?? base.colors.watermark,
    },
    bodyVisible: s.symbol.body_visible,
    bordersVisible: s.symbol.borders_visible,
    wicksVisible: s.symbol.wicks_visible,
    colorOnPreviousClose: s.symbol.color_on_previous_close,
    lineWidth: s.symbol.line_width,
    baselineLevelPercent: s.baseline.level_percent,
    precision: s.symbol.precision,
    gridVert: s.lines.grid_vert,
    gridHorz: s.lines.grid_horz,
    crosshairStyle: s.lines.crosshair_style,
    textSize: s.lines.text_size,
    watermark: s.lines.watermark ? watermark : null,
    marginTop: s.canvas.margin_top / 100,
    marginBottom: s.canvas.margin_bottom / 100,
    rightOffset: s.canvas.margin_right,
    autoScale: s.scales.auto,
    invertScale: s.scales.invert,
    lockRatio: s.scales.lock_ratio,
    priceOnly: s.scales.price_only,
    scalePlacement: s.scales.placement,
    mergeCompare: s.scales.merge_compare,
    lastPriceLabel: s.scales.labels.symbol_last,
    lastPriceLine: s.scales.labels.symbol_last_line,
    indicatorLabels: s.scales.labels.indicator_values,
  };
}

/** A time zone offered by the pickers. */
export interface TimeZoneChoice {
  /** Setting value: `exchange`, `UTC`, `local` or an IANA zone. */
  value: string;
  /** Label. */
  label: string;
}

/** Cities offered after Exchange, UTC and the browser's zone. */
export const TIME_ZONE_CITIES: readonly TimeZoneChoice[] = [
  {value: 'Pacific/Honolulu', label: 'Honolulu'},
  {value: 'America/Los_Angeles', label: 'Los Angeles'},
  {value: 'America/Chicago', label: 'Chicago'},
  {value: 'America/New_York', label: 'New York'},
  {value: 'America/Toronto', label: 'Toronto'},
  {value: 'America/Sao_Paulo', label: 'São Paulo'},
  {value: 'Europe/London', label: 'London'},
  {value: 'Europe/Berlin', label: 'Berlin'},
  {value: 'Europe/Zurich', label: 'Zurich'},
  {value: 'Europe/Moscow', label: 'Moscow'},
  {value: 'Asia/Dubai', label: 'Dubai'},
  {value: 'Asia/Kolkata', label: 'Kolkata (Mumbai)'},
  {value: 'Asia/Bangkok', label: 'Bangkok'},
  {value: 'Asia/Singapore', label: 'Singapore'},
  {value: 'Asia/Hong_Kong', label: 'Hong Kong'},
  {value: 'Asia/Shanghai', label: 'Shanghai'},
  {value: 'Asia/Taipei', label: 'Taipei'},
  {value: 'Asia/Seoul', label: 'Seoul'},
  {value: 'Asia/Tokyo', label: 'Tokyo'},
  {value: 'Australia/Sydney', label: 'Sydney'},
  {value: 'Pacific/Auckland', label: 'Auckland'},
];

/**
 * Returns the browser's time zone.
 * @return IANA zone; `UTC` when the browser does not say.
 */
export function localTimeZone(): string {
  try {
    return Intl.DateTimeFormat().resolvedOptions().timeZone || 'UTC';
  } catch {
    return 'UTC';
  }
}

/**
 * Returns every choice of the pickers: Exchange, UTC, the browser's zone,
 * then the cities. The Exchange and Local frames translate with the active
 * locale; the zone abbreviations and city names stay verbatim.
 * @param exchangeLabel Label of the exchange choice, e.g. `Exchange (ET)`.
 * @return Choices.
 */
export function timeZoneChoices(
  exchangeLabel = translate('Exchange')
): TimeZoneChoice[] {
  return [
    {value: 'exchange', label: exchangeLabel},
    {value: 'UTC', label: 'UTC'},
    {
      value: 'local',
      label: translate('Local ({{zone}})', 'shell', {
        zone: localTimeZone(),
      }),
    },
    ...TIME_ZONE_CITIES,
  ];
}

/**
 * Resolves a time zone setting for the chart port.
 * @param setting Setting value.
 * @param calendar Session calendar of the chart's instrument.
 * @return IANA zone the labels use, or undefined for the default
 *     (exchange time on session markets, else UTC).
 */
export function resolveTimeZone(
  setting: string,
  calendar: BarCalendar | null | undefined
): string | undefined {
  if (setting === 'exchange') return undefined;
  if (setting === 'local') return localTimeZone();
  if (setting === 'UTC') {
    return calendar && !calendar.continuous ? 'UTC' : undefined;
  }
  return setting;
}

/** How large numbers read: thousands, millions, billions or lakhs, crores. */
export type LargeNumberStyle = 'western' | 'indian';

/** Large-number style per market group. */
export type LargeNumberStyles = Readonly<
  Partial<Record<MarketGroup, LargeNumberStyle>>
>;

/** Storage key of the large-number styles. */
export const LARGE_NUMBERS_STORAGE_KEY = 'joseph.largeNumbers.v1';

/**
 * Returns the style of a market: the saved one, else lakhs and crores for
 * Indian stocks and millions elsewhere.
 * @param styles Saved styles.
 * @param group Market group, or null while unknown.
 * @return Style.
 */
export function largeNumberStyle(
  styles: LargeNumberStyles,
  group: MarketGroup | null
): LargeNumberStyle {
  if (group === null) return 'western';
  return styles[group] ?? (group === 'in' ? 'indian' : 'western');
}

/**
 * Reads saved styles, keeping valid entries only.
 * @param raw Stored text, or null.
 * @return Styles.
 */
export function parseLargeNumberStyles(raw: string | null): LargeNumberStyles {
  try {
    const value: unknown = raw ? JSON.parse(raw) : {};
    if (!value || typeof value !== 'object') return {};
    const out: Partial<Record<MarketGroup, LargeNumberStyle>> = {};
    for (const [key, style] of Object.entries(value)) {
      if (
        ['crypto', 'rwa', 'tw', 'us', 'in', 'bonds'].includes(key) &&
        (style === 'western' || style === 'indian')
      ) {
        out[key as MarketGroup] = style;
      }
    }
    return out;
  } catch {
    return {};
  }
}

/**
 * Formats a number with the digit grouping of a style: `12,345,678` or
 * `1,23,45,678`. The locale here is venue convention, not user language:
 * `indian` always groups lakhs and crores as `en-IN` (the NSE default of
 * `largeNumberStyle`), and `western` keeps the terminal's standard
 * `en-US` grouping whatever the interface language is. The user locale
 * drives language and the default grouping of the general formatters
 * (`formatNumber`), not this venue-driven style switch.
 * @param value Number.
 * @param digits Fraction digits.
 * @param style Large-number style.
 * @return Text; negative numbers use a minus sign.
 */
export function groupNumber(
  value: number,
  digits: number,
  style: LargeNumberStyle
): string {
  return value
    .toLocaleString(style === 'indian' ? 'en-IN' : 'en-US', {
      minimumFractionDigits: digits,
      maximumFractionDigits: digits,
    })
    .replace('-', '−');
}

/**
 * Formats a large number compactly: `12.3K`, `4.5M`, `6.7B` or, in the
 * Indian style, `12.3K`, `4.5L` (lakh, 10⁵) and `6.7Cr` (crore, 10⁷).
 * @param value Number.
 * @param style Large-number style.
 * @return Text.
 */
export function compactNumber(value: number, style: LargeNumberStyle): string {
  if (!Number.isFinite(value)) return '—';
  const units: Array<[number, string]> =
    style === 'indian'
      ? [
          [1e7, 'Cr'],
          [1e5, 'L'],
          [1e3, 'K'],
        ]
      : [
          [1e12, 'T'],
          [1e9, 'B'],
          [1e6, 'M'],
          [1e3, 'K'],
        ];
  for (const [size, suffix] of units) {
    const scaled = value / size;
    const digits = Math.abs(scaled) >= 99.95 ? 0 : 1;
    if (Math.abs(Number(scaled.toFixed(digits))) >= 1) {
      return `${groupNumber(Number(scaled.toFixed(digits)), digits, style)}${suffix}`;
    }
  }
  return groupNumber(value, Math.abs(value) >= 100 ? 0 : 2, style);
}
