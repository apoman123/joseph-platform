/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The pure seam of the news widget: which ticker of the
 * active instrument the licensed news feed can query, the widget's
 * header label, the removal of repeated articles and the sentiment
 * score formatting.
 */

import {parseInstrumentId, type NewsItem} from '@joseph/contracts';

/**
 * The engine's news symbol constraints: at most 16 characters of
 * letters, digits, `. : ^ _ -` (the Python news router's
 * `_SYMBOL_PATTERN` and its `max_length`).
 */
const NEWS_SYMBOL_PATTERN = /^[A-Za-z0-9.:^_-]+$/;

/** The engine's maximum news symbol length in characters. */
const MAX_SYMBOL_LENGTH = 16;

/**
 * Returns the news ticker of an instrument id, when the engine's news
 * route can query it.
 * @param instrumentId Canonical instrument id, e.g. `nasdaq:stock:AAPL`.
 * @return The venue market id when it matches the engine's symbol
 *     pattern, else null.
 */
export function symbolOf(instrumentId: string): string | null {
  try {
    const {venueMarketId} = parseInstrumentId(instrumentId);
    return NEWS_SYMBOL_PATTERN.test(venueMarketId) &&
      venueMarketId.length <= MAX_SYMBOL_LENGTH
      ? venueMarketId
      : null;
  } catch {
    // A malformed id never carries news.
    return null;
  }
}

/**
 * Returns the ticker text the widget header shows.
 * @param instrumentId Canonical instrument id.
 * @return The venue market id, or the raw id when it is malformed.
 */
export function tickerLabel(instrumentId: string): string {
  try {
    return parseInstrumentId(instrumentId).venueMarketId;
  } catch {
    return instrumentId;
  }
}

/**
 * Removes repeated articles from a feed (the OpenTern news widget drops
 * repeats): the first article of each canonical link wins; articles
 * without a link are deduplicated by their headline. Articles without
 * either are dropped, as they show nothing.
 * @param items Articles in the provider's order.
 * @return The articles without repeats, in the same order.
 */
export function dedupeRepeats(items: readonly NewsItem[]): NewsItem[] {
  const seen = new Set<string>();
  const unique: NewsItem[] = [];
  for (const item of items) {
    const key = item.url.trim() || item.title.trim().toLowerCase();
    if (!key || seen.has(key)) continue;
    seen.add(key);
    unique.push(item);
  }
  return unique;
}

/**
 * Formats a mean sentiment score with a leading sign and two decimals.
 * @param score Mean score in [-1, 1].
 * @return Text such as `+0.45` or `−0.30`.
 */
export function formatScore(score: number): string {
  const sign = score < 0 ? '−' : '+';
  return `${sign}${Math.abs(score).toFixed(2)}`;
}

/**
 * Maps a sentiment verdict label to the global badge modifier that
 * carries its tone: bullish greens, bearish reds, everything else the
 * muted badge.
 * @param label Verdict label such as `Strongly Bullish`.
 * @return Badge modifier class such as `j-badge--bid`.
 */
export function verdictBadge(label: string): string {
  if (label.includes('Bullish')) return 'j-badge--bid';
  if (label.includes('Bearish')) return 'j-badge--ask';
  return 'j-badge--muted';
}
