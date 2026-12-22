/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The pure seam of the order-flow widget: the depth
 * ladder of a served order book (price rows with the running total of
 * their side, the OpenTern book tab's price, amount and total), the
 * spread and mid readout, the merge rule for books arriving from the
 * stream and from REST refreshes, the feed status line and the
 * refusal text of markets the engine serves no book for.
 */

import {
  Decimal,
  parseInstrumentId,
  VENUE_NAMES,
  type BookLevel,
  type OrderBook,
  type StreamStatus,
} from '@joseph/contracts';
import {translate} from '@joseph/i18n';

/** A book older than this is stale, the threshold the engines flag (5 s). */
export const STALE_AFTER_MS = 5_000;

/**
 * The widget's answer for a market the engine serves no book for; the
 * OpenTern DOM's sentence for unsupported markets (`dom/mod.rs:237`).
 * English source text; `refusalText` translates it for display.
 */
export const NO_BOOK_MESSAGE = 'No free order book for this market.';

/** Refusal messages the engines answer for a market without a book route. */
const NO_BOOK_PATTERN = /no (rust )?order book|not served/i;

/** The hundred, for percentage readouts. */
const PERCENT = Decimal.parse('100');

/** The two, for the mid price. */
const TWO = Decimal.parse('2');

/** One price row of the depth ladder. */
export interface LadderRow {
  /** Side of the book the row belongs to. */
  side: 'ask' | 'bid';
  /** Price as the engine sent it. */
  price: string;
  /** Base quantity resting at the price. */
  size: string;
  /** Running total of the side from the top of the book inward. */
  cumulative: string;
  /** The cumulative as a percentage of the deepest total, for the depth bar. */
  barPercent: number;
}

/** The depth ladder of one book; both sides best-price first. */
export interface Ladder {
  /** Ask rows, best (lowest) ask first; the panel renders them reversed. */
  asks: LadderRow[];
  /** Bid rows, best (highest) bid first. */
  bids: LadderRow[];
}

/** The spread and mid readout of one book's top of book. */
export interface SpreadMid {
  /** Best ask minus best bid. */
  spread: string;
  /** Mean of the best bid and the best ask. */
  mid: string;
  /** The spread as a percentage of the mid; null when the mid is zero. */
  spreadPct: string | null;
}

/** A parsed level before the depth-bar scaling. */
interface ParsedLevel {
  /** Side of the book the level belongs to. */
  side: 'ask' | 'bid';
  /** The level's price. */
  price: Decimal;
  /** The level's base quantity. */
  size: Decimal;
  /** The side's running total up to and including the level. */
  cumulative: Decimal;
}

/**
 * Parses one side's levels into rows: levels the contract decimal cannot
 * parse are skipped, never guessed, and the side's running total
 * accumulates from the best price inward (the OpenTern book tab keeps a
 * running total per side).
 * @param levels The venue's levels of one side, `[price, base_quantity]`.
 * @param side Which side they are.
 * @return Parsed levels, best price first, with their running totals.
 */
function parseSide(
  levels: readonly BookLevel[],
  side: 'ask' | 'bid'
): ParsedLevel[] {
  const parsed: ParsedLevel[] = [];
  for (const level of levels) {
    const [price, size] = level;
    if (!Decimal.isValid(price) || !Decimal.isValid(size)) continue;
    parsed.push({
      side,
      price: Decimal.parse(price),
      size: Decimal.parse(size),
      cumulative: Decimal.zero(),
    });
  }
  // Best first: the lowest ask, the highest bid.
  parsed.sort((a, b) =>
    side === 'ask' ? a.price.cmp(b.price) : b.price.cmp(a.price)
  );
  let total = Decimal.zero();
  for (const row of parsed) {
    total = total.add(row.size);
    row.cumulative = total;
  }
  return parsed;
}

/**
 * Builds the depth ladder of a book: one row per level per side with the
 * side's running total, and each row's share of the deepest total for
 * the depth bar.
 * @param book Order book of the selected instrument.
 * @return Ladder with both sides best-price first.
 */
export function buildLadder(book: OrderBook): Ladder {
  const asks = parseSide(book.asks, 'ask');
  const bids = parseSide(book.bids, 'bid');
  let deepest = Decimal.zero();
  for (const row of [...asks, ...bids]) {
    if (row.cumulative.cmp(deepest) > 0) deepest = row.cumulative;
  }
  const scaled = deepest.cmp(Decimal.zero()) <= 0 ? null : deepest;
  const toRow = (level: ParsedLevel): LadderRow => ({
    side: level.side,
    price: level.price.toString(),
    size: level.size.toString(),
    cumulative: level.cumulative.toString(),
    barPercent:
      scaled === null
        ? 0
        : Math.min(
            100,
            Math.max(0, level.cumulative.div(scaled).mul(PERCENT).toNumber())
          ),
  });
  return {asks: asks.map(toRow), bids: bids.map(toRow)};
}

/**
 * Returns the best (lowest or highest) parsable price of one side.
 * @param levels The venue's levels of one side.
 * @param pick `min` for the ask side, `max` for the bid side.
 * @return The best price, or null when no level parses.
 */
function bestOf(
  levels: readonly BookLevel[],
  pick: 'min' | 'max'
): Decimal | null {
  let best: Decimal | null = null;
  for (const level of levels) {
    const [price] = level;
    if (!Decimal.isValid(price)) continue;
    const value = Decimal.parse(price);
    if (
      best === null ||
      (pick === 'min' ? value.cmp(best) < 0 : value.cmp(best) > 0)
    ) {
      best = value;
    }
  }
  return best;
}

/**
 * Returns the spread and mid readout of a book's top of book: the best
 * ask minus the best bid and their mean, with the spread as a percentage
 * of the mid. Needs both edges; a one-sided book has no spread.
 * @param book Order book.
 * @return Spread, mid and spread percent, or null without two edges.
 */
export function spreadAndMid(book: OrderBook): SpreadMid | null {
  const bestBid = bestOf(book.bids, 'max');
  const bestAsk = bestOf(book.asks, 'min');
  if (bestBid === null || bestAsk === null) return null;
  const spread = bestAsk.sub(bestBid);
  const mid = bestBid.add(bestAsk).div(TWO);
  return {
    spread: spread.toString(),
    mid: mid.toString(),
    spreadPct: mid.isZero() ? null : spread.div(mid).mul(PERCENT).toFixed(2),
  };
}

/**
 * Merges one book into the displayed book. A book is state, not a log:
 * the update with the newer `received_at_ms` wins, and a late answer
 * (a REST refresh landing behind a fresher stream update) is dropped.
 * @param current The displayed book, or null.
 * @param incoming Book from the stream or a REST refresh.
 * @return The book to display.
 */
export function mergeBook(
  current: OrderBook | null,
  incoming: OrderBook
): OrderBook {
  if (current === null || incoming.received_at_ms >= current.received_at_ms) {
    return incoming;
  }
  return current;
}

/** The widget's feed status, mirroring the OpenTern DOM's status line. */
export type FeedStatus = 'connecting' | 'live' | 'stale' | 'reconnecting';

/**
 * Maps the book, the stream connection and the clock to the widget's
 * status. A reconnecting stream wins; a missing book is connecting; a
 * book the engine flags stale, or none newer than 5 s, is stale (the
 * OpenTern DOM answers Live, Stale after 5 s, Reconnecting and
 * Connecting, plus the venue name, which the header carries).
 * @param book The displayed book, or null.
 * @param streamStatus The stream connection status, or null before the
 *     client reports one.
 * @param nowMs The current clock in epoch milliseconds.
 * @return Status key.
 */
export function feedStatus(
  book: OrderBook | null,
  streamStatus: StreamStatus | null,
  nowMs: number
): FeedStatus {
  if (streamStatus === 'RECONNECTING') return 'reconnecting';
  if (book === null) return 'connecting';
  if (book.stale || nowMs - book.received_at_ms > STALE_AFTER_MS) {
    return 'stale';
  }
  return 'live';
}

/**
 * Returns the status text the widget's badge shows.
 * @param status Status key.
 * @return Text such as `Live`.
 */
export function statusLabel(status: FeedStatus): string {
  switch (status) {
    case 'live':
      return translate('Live', 'features-other');
    case 'stale':
      return translate('Stale', 'features-other');
    case 'reconnecting':
      return translate('Reconnecting', 'features-other');
    default:
      return translate('Connecting', 'features-other');
  }
}

/**
 * Maps the status to the global badge modifier that carries its tone:
 * live greens, everything else the muted badge.
 * @param status Status key.
 * @return Badge modifier class such as `j-badge--bid`.
 */
export function statusBadge(status: FeedStatus): string {
  return status === 'live' ? 'j-badge--bid' : 'j-badge--muted';
}

/**
 * Returns the ticker text the widget header shows.
 * @param instrumentId Canonical instrument id.
 * @return The venue market id, or the raw id when it is malformed.
 */
export function symbolLabel(instrumentId: string): string {
  try {
    return parseInstrumentId(instrumentId).venueMarketId;
  } catch {
    return instrumentId;
  }
}

/**
 * Returns the display name of an instrument's venue.
 * @param instrumentId Canonical instrument id.
 * @return The venue name, or null when the id is malformed.
 */
export function venueLabel(instrumentId: string): string | null {
  try {
    return VENUE_NAMES[parseInstrumentId(instrumentId).venue] ?? null;
  } catch {
    return null;
  }
}

/**
 * Classifies a failed order-book request. The engines refuse a market
 * without a book route ("venue or market type has no order book",
 * "venue or market type has no Rust order book", "order books are not
 * served by this Rust server"); the OpenTern DOM answered that with its
 * own sentence. Anything else is a transient failure the panel shows
 * verbatim.
 * @param error The rejection cause.
 * @return The no-book message, or null for a transient failure.
 */
export function refusalText(error: unknown): string | null {
  const message = error instanceof Error ? error.message : String(error);
  return NO_BOOK_PATTERN.test(message)
    ? translate(NO_BOOK_MESSAGE, 'features-other')
    : null;
}
