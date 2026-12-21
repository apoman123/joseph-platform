/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Watchlist flags (pure): one flag per symbol in seven
 * colours, shown in every list; clicking the flag again removes it. The
 * flag rides in the feature settings keyed by the symbol of the
 * instrument id, so the same symbol on two venues shares its flag.
 */

/**
 * The flag colours in palette order; the index is the stored value.
 */
export const FLAG_COLORS: ReadonlyArray<{
  /** Palette key, for labels and test ids. */
  id: string;
  /** Colour name shown in the flag menu. */
  label: string;
  /** Fill colour of the flag glyph. */
  color: string;
}> = [
  {id: 'red', label: 'Red', color: '#f23645'},
  {id: 'orange', label: 'Orange', color: '#ff9f43'},
  {id: 'yellow', label: 'Yellow', color: '#fdd835'},
  {id: 'green', label: 'Green', color: '#26a69a'},
  {id: 'blue', label: 'Blue', color: '#2962ff'},
  {id: 'purple', label: 'Purple', color: '#9c6ade'},
  {id: 'grey', label: 'Grey', color: '#787b86'},
];

/**
 * Returns the symbol part of an instrument id
 * (`venue:market_type:venue_market_id`).
 * @param instrumentId Canonical instrument id.
 * @return The symbol, or the whole id when it has no second colon.
 */
export function symbolOf(instrumentId: string): string {
  const parts = instrumentId.split(':');
  return parts.length > 2 ? parts.slice(2).join(':') : instrumentId;
}

/**
 * Reads stored flags defensively: symbol keys mapped to palette indexes.
 * Unknown keys and out-of-range or non-integer indexes are dropped.
 * @param value Stored value (untrusted).
 * @return Flags by symbol; empty when nothing valid remains.
 */
export function normalizeFlags(value: unknown): Record<string, number> {
  if (!value || typeof value !== 'object' || Array.isArray(value)) return {};
  const out: Record<string, number> = {};
  for (const [symbol, index] of Object.entries(
    value as Record<string, unknown>
  )) {
    if (
      typeof index === 'number' &&
      Number.isInteger(index) &&
      index >= 0 &&
      index < FLAG_COLORS.length
    ) {
      out[symbol] = index;
    }
  }
  return out;
}

/**
 * Returns the palette index of a symbol's flag.
 * @param flags Current flags.
 * @param symbol Symbol to look up.
 * @return Palette index, or null when the symbol has no valid flag.
 */
export function flagOf(
  flags: Readonly<Record<string, number>>,
  symbol: string
): number | null {
  const index = flags[symbol];
  return typeof index === 'number' &&
    Number.isInteger(index) &&
    index >= 0 &&
    index < FLAG_COLORS.length
    ? index
    : null;
}

/**
 * Sets or clears one symbol's flag.
 * @param flags Current flags.
 * @param symbol Symbol to flag.
 * @param color Palette index, or null to clear the flag.
 * @return New flags; the input is never changed.
 */
export function withFlag(
  flags: Readonly<Record<string, number>>,
  symbol: string,
  color: number | null
): Record<string, number> {
  const next = {...flags};
  if (color === null) delete next[symbol];
  else next[symbol] = color;
  return next;
}
