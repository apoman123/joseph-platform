/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Structured drawing options over both tool families: the
 * first-party tools keep them in the contract style and `props`, the
 * `reference.*` tools in `props.reference_style` (over the package's
 * factory style). The style bar and the drawing settings dialog read and
 * write options through these functions only, so no panel edits raw JSON.
 *
 * Every writer returns a new document; the caller records it as one
 * undoable store update.
 */

import {
  Decimal,
  type DrawingDocument,
  type DrawingStyle,
} from '@joseph/contracts';
import {REFERENCE_PREFIX, referenceFactoryStyle} from '@joseph/drawing-tools';
import {translate} from '@joseph/i18n';

/** Which structured options a tool offers. */
export interface DrawingOptionSet {
  /** Extend left / right toggles. */
  extend: boolean;
  /** Stats toggle (change, %, bars, time, angle; positions: always show). */
  stats: boolean;
  /** Price labels toggle. */
  priceLabels: boolean;
  /** Text panel (colour, size, bold, italic, placement). */
  text: boolean;
  /** Second colour (fill, zones, down volume). */
  secondColor: boolean;
  /** Levels panel (Fibonacci, pitchfork). */
  levels: boolean;
  /** Position panel (take profit, stop loss, sizing). */
  position: boolean;
  /** Inline price field (horizontal line and ray). */
  inlinePrice: boolean;
}

/** Values of the simple options. */
export interface DrawingOptionValues {
  /** Line extends past its first point. */
  extendLeft: boolean;
  /** Line extends past its second point. */
  extendRight: boolean;
  /** Stats shown. */
  stats: boolean;
  /** Price labels shown. */
  priceLabels: boolean;
  /** Text colour (`#rrggbb`), or null for the line colour. */
  textColor: string | null;
  /** Font size in CSS pixels. */
  fontSize: number;
  /** Bold text. */
  bold: boolean;
  /** Italic text. */
  italic: boolean;
  /** Horizontal text placement. */
  textAlign: 'left' | 'center' | 'right';
  /** Vertical text placement. */
  textValign: 'top' | 'middle' | 'bottom';
  /** Second colour, or null when off. */
  secondColor: string | null;
}

/** One level of a levels-based tool. */
export interface DrawingLevel {
  /** Coefficient as a decimal string (e.g. `0.618`). */
  value: string;
  /** Colour, or null for the drawing colour. */
  color: string | null;
  /** Whether the level is drawn. */
  visible: boolean;
}

/** Position plan: prices and sizing. */
export interface DrawingPosition {
  /** Long or short. */
  side: 'long' | 'short';
  /** Entry price (decimal string). */
  entry: string;
  /** Take-profit price (decimal string). */
  target: string;
  /** Stop-loss price (decimal string). */
  stop: string;
  /** Account size. */
  account: string;
  /** Risk: percent of the account or an amount. */
  risk: string;
  /** Whether `risk` is a percent. */
  riskIsPercent: boolean;
  /** Lot size the quantity rounds down to; 0 for any. */
  lot: string;
  /** Whether the stats show without selecting the drawing. */
  alwaysShowStats: boolean;
}

/** Reference kinds of straight lines (extend, stats, text). */
const REF_LINES = new Set([
  'trend-line',
  'ray',
  'extended-line',
  'info-line',
  'arrow',
]);

/** First-party straight lines (extend, stats, text). */
const FP_LINES = new Set([
  'trendline',
  'ray',
  'extended-line',
  'info-line',
  'arrow',
]);

/** Tools with price labels. */
const PRICE_LABELS = new Set([
  'horizontal-line',
  'horizontal-ray',
  'cross-line',
  'fib-retracement',
  'trend-based-fib-extension',
  'fib-extension',
  'fib-time-zone',
  'fib-time-zones',
]);

/** Tools with a level list. */
const LEVELS = new Set([
  'fib-retracement',
  'trend-based-fib-extension',
  'fib-extension',
  'pitchfork',
  'schiff-pitchfork',
  'modified-schiff-pitchfork',
  'fib-time-zone',
  'fib-time-zones',
]);

/** Tools with a second colour (fills, zones, down volume). */
const SECOND_COLOR = new Set([
  'rectangle',
  'triangle',
  'ellipse',
  'circle',
  'parallel-channel',
  'price-range',
  'date-range',
  'date-and-price-range',
  'date-price-range',
  'fixed-range-volume-profile',
  'anchored-volume-profile',
  'callout',
  'zone-box',
  'flat-top-bottom',
  'pitchfork',
  'schiff-pitchfork',
  'modified-schiff-pitchfork',
]);

/** Tools whose text the user types. */
const TEXT = new Set([
  ...REF_LINES,
  ...FP_LINES,
  'text',
  'note',
  'callout',
  'price-label',
  'price-note',
  'arrow-mark-up',
  'arrow-mark-down',
  'horizontal-line',
  'horizontal-ray',
  'vertical-line',
  'rectangle',
  'zone-box',
  'comment',
  'pin',
  'signpost',
]);

/**
 * Returns the tool kind: the id without the `reference.` prefix.
 * @param toolId Tool id.
 * @return Kind.
 */
export function kindOf(toolId: string): string {
  return toolId.startsWith(REFERENCE_PREFIX)
    ? toolId.slice(REFERENCE_PREFIX.length)
    : toolId;
}

/**
 * Returns whether a drawing belongs to the reference family.
 * @param doc Drawing.
 * @return True for `reference.*` tool ids.
 */
function isReference(doc: Pick<DrawingDocument, 'tool_id'>): boolean {
  return doc.tool_id.startsWith(REFERENCE_PREFIX);
}

/**
 * Returns the options a tool offers.
 * @param toolId Tool id.
 * @return Option set.
 */
export function optionsFor(toolId: string): DrawingOptionSet {
  const kind = kindOf(toolId);
  const reference = toolId.startsWith(REFERENCE_PREFIX);
  const line = reference ? REF_LINES.has(kind) : FP_LINES.has(kind);
  const position = kind === 'long-position' || kind === 'short-position';
  return {
    extend: line,
    stats: line || position,
    priceLabels: PRICE_LABELS.has(kind) || (reference && position),
    text: TEXT.has(kind),
    secondColor: SECOND_COLOR.has(kind),
    levels: LEVELS.has(kind),
    position,
    inlinePrice: kind === 'horizontal-line' || kind === 'horizontal-ray',
  };
}

/**
 * Returns a drawing's props as a record.
 * @param doc Drawing.
 * @return Props (a fresh object).
 */
function propsOf(doc: DrawingDocument): Record<string, unknown> {
  // The generated contract types `props` as `{}`; it is a JSON object.
  return {...(doc.props as Record<string, unknown> | undefined)};
}

/**
 * Returns the reference style of a drawing over its factory style.
 * @param doc Reference drawing.
 * @return Style record (empty for other drawings).
 */
export function referenceStyleOf(
  doc: DrawingDocument
): Record<string, unknown> {
  const saved = propsOf(doc).reference_style;
  return {
    ...(referenceFactoryStyle(doc.tool_id) ?? {}),
    ...(saved && typeof saved === 'object' && !Array.isArray(saved)
      ? (saved as Record<string, unknown>)
      : {}),
  };
}

/**
 * Returns a drawing with reference-style keys changed (saved keys only;
 * the factory keys stay implicit).
 * @param doc Reference drawing.
 * @param patch Keys to set.
 * @return New document.
 */
function withReferenceStyle(
  doc: DrawingDocument,
  patch: Record<string, unknown>
): DrawingDocument {
  const props = propsOf(doc);
  const saved =
    props.reference_style && typeof props.reference_style === 'object'
      ? (props.reference_style as Record<string, unknown>)
      : {};
  return {...doc, props: {...props, reference_style: {...saved, ...patch}}};
}

/**
 * Reads a boolean.
 * @param value Candidate.
 * @param fallback Value when not a boolean.
 * @return Boolean.
 */
function bool(value: unknown, fallback: boolean): boolean {
  return typeof value === 'boolean' ? value : fallback;
}

/**
 * Reads one of several strings.
 * @param value Candidate.
 * @param allowed Allowed values.
 * @param fallback Value when not allowed.
 * @return Value.
 */
function pick<T extends string>(
  value: unknown,
  allowed: readonly T[],
  fallback: T
): T {
  return allowed.includes(value as T) ? (value as T) : fallback;
}

/** Horizontal placements. */
const H_ALIGN = ['left', 'center', 'right'] as const;
/** Vertical placements. */
const V_ALIGN = ['top', 'middle', 'bottom'] as const;

/**
 * Reads a `#rrggbb` colour (an alpha suffix and rgba() are dropped to
 * null).
 * @param value Candidate.
 * @return Colour or null.
 */
function hexColor(value: unknown): string | null {
  return typeof value === 'string' && /^#[0-9a-fA-F]{6}/.test(value)
    ? value.slice(0, 7)
    : null;
}

/**
 * Reads the simple option values of a drawing.
 * @param doc Drawing.
 * @return Values (defaults where a value is absent).
 */
export function readOptions(doc: DrawingDocument): DrawingOptionValues {
  const kind = kindOf(doc.tool_id);
  if (isReference(doc)) {
    const s = referenceStyleOf(doc);
    return {
      extendLeft: bool(doc.style.extend_left ?? s.extendLeft, false),
      extendRight: bool(
        doc.style.extend_right ?? s.extendRight,
        kind === 'ray' || kind === 'extended-line'
      ),
      stats: bool(s.showStats, kind === 'info-line'),
      priceLabels: bool(s.showPriceLabels, false),
      textColor: hexColor(s.textColor),
      fontSize: typeof s.fontSize === 'number' ? s.fontSize : 12,
      bold: bool(s.bold, false),
      italic: bool(s.italic, false),
      textAlign: pick(s.horzLabelsAlign, H_ALIGN, 'center'),
      textValign: pick(s.vertLabelsAlign, V_ALIGN, 'top'),
      secondColor:
        s.fillBackground === false
          ? null
          : (hexColor(s.backgroundColor) ??
            (s.fillBackground === true ? doc.style.color.slice(0, 7) : null)),
    };
  }
  const props = propsOf(doc);
  return {
    extendLeft: doc.style.extend_left === true,
    extendRight: doc.style.extend_right === true,
    stats: bool(props.stats, kind === 'info-line'),
    priceLabels: doc.style.show_labels === true,
    textColor: hexColor(doc.style.text_color),
    fontSize: doc.style.font_size ?? 12,
    bold: bool(props.bold, false),
    italic: bool(props.italic, false),
    textAlign: pick(props.text_align, H_ALIGN, 'center'),
    textValign: pick(props.text_valign, V_ALIGN, 'top'),
    secondColor: hexColor(doc.style.fill_color),
  };
}

/**
 * Returns a drawing with simple options changed.
 * @param doc Drawing.
 * @param patch Options to set.
 * @return New document (the caller sets `updated_at_ms`).
 */
export function withOptions(
  doc: DrawingDocument,
  patch: Partial<DrawingOptionValues>
): DrawingDocument {
  const style: Partial<DrawingStyle> = {};
  if (patch.extendLeft !== undefined) style.extend_left = patch.extendLeft;
  if (patch.extendRight !== undefined) style.extend_right = patch.extendRight;
  if (isReference(doc)) {
    const ref: Record<string, unknown> = {};
    if (patch.stats !== undefined) ref.showStats = patch.stats;
    if (patch.priceLabels !== undefined) {
      ref.showPriceLabels = patch.priceLabels;
    }
    if (patch.textColor !== undefined) {
      ref.textColor = patch.textColor ?? undefined;
    }
    if (patch.fontSize !== undefined) {
      ref.fontSize = patch.fontSize;
      style.font_size = patch.fontSize;
    }
    if (patch.bold !== undefined) ref.bold = patch.bold;
    if (patch.italic !== undefined) ref.italic = patch.italic;
    if (patch.textAlign !== undefined) ref.horzLabelsAlign = patch.textAlign;
    if (patch.textValign !== undefined) ref.vertLabelsAlign = patch.textValign;
    if (patch.secondColor !== undefined) {
      ref.fillBackground = patch.secondColor !== null;
      if (patch.secondColor !== null) {
        ref.backgroundColor = patch.secondColor;
        style.fill_color = patch.secondColor;
      } else {
        style.fill_color = null;
      }
    }
    // Extension lives in the contract style, which the bridge reads first.
    const next = withReferenceStyle(doc, ref);
    return {...next, style: {...next.style, ...style}};
  }
  const props = propsOf(doc);
  if (patch.stats !== undefined) props.stats = patch.stats;
  if (patch.priceLabels !== undefined) style.show_labels = patch.priceLabels;
  if (patch.textColor !== undefined) style.text_color = patch.textColor;
  if (patch.fontSize !== undefined) style.font_size = patch.fontSize;
  if (patch.bold !== undefined) props.bold = patch.bold;
  if (patch.italic !== undefined) props.italic = patch.italic;
  if (patch.textAlign !== undefined) props.text_align = patch.textAlign;
  if (patch.textValign !== undefined) props.text_valign = patch.textValign;
  if (patch.secondColor !== undefined) {
    style.fill_color =
      patch.secondColor === null ? null : `${patch.secondColor.slice(0, 7)}40`;
  }
  return {...doc, style: {...doc.style, ...style}, props};
}

/**
 * Reads a level coefficient as a decimal string.
 * @param value Number or decimal string.
 * @return Decimal string, or null when unreadable.
 */
function coefficient(value: unknown): string | null {
  if (typeof value === 'number' && Number.isFinite(value)) {
    return Decimal.fromNumber(value, 10).toString();
  }
  return typeof value === 'string' && Decimal.isValid(value) ? value : null;
}

/**
 * Reads a drawing's levels.
 * @param doc Drawing with a level list.
 * @return Levels in order (the tool's standard levels when none are saved).
 */
export function readLevels(doc: DrawingDocument): DrawingLevel[] {
  const raw = isReference(doc)
    ? referenceStyleOf(doc).levels
    : propsOf(doc).levels;
  if (!Array.isArray(raw)) return [];
  const levels: DrawingLevel[] = [];
  for (const item of raw as unknown[]) {
    if (typeof item === 'string' || typeof item === 'number') {
      const value = coefficient(item);
      if (value !== null) levels.push({value, color: null, visible: true});
      continue;
    }
    if (!item || typeof item !== 'object') continue;
    // A level object: `coeff` (reference) or `value` (Rust core).
    const entry = item as Record<string, unknown>;
    const value = coefficient(entry.coeff ?? entry.value);
    if (value === null) continue;
    levels.push({
      value,
      color: hexColor(entry.color),
      visible: bool(entry.visible, true),
    });
  }
  return levels;
}

/**
 * Returns a drawing with its levels replaced. Reference drawings keep each
 * level's other settings (width, style, label) by position; first-party
 * drawings store the visible coefficients as decimal strings.
 * @param doc Drawing with a level list.
 * @param levels New levels.
 * @return New document.
 */
export function withLevels(
  doc: DrawingDocument,
  levels: readonly DrawingLevel[]
): DrawingDocument {
  if (isReference(doc)) {
    const before = referenceStyleOf(doc).levels;
    const old = Array.isArray(before) ? (before as unknown[]) : [];
    return withReferenceStyle(doc, {
      levels: levels.map((level, i) => {
        const previous = old[i];
        return {
          ...(previous && typeof previous === 'object'
            ? (previous as Record<string, unknown>)
            : {}),
          coeff: Number(level.value),
          color: level.color ?? doc.style.color.slice(0, 7),
          visible: level.visible,
        };
      }),
    });
  }
  return {
    ...doc,
    props: {
      ...propsOf(doc),
      levels: levels.filter(l => l.visible).map(l => l.value),
    },
  };
}

/**
 * Returns the price step used for position offsets of reference drawings
 * (the package counts stop and target in ticks).
 * @param tickSize Instrument tick size, or null.
 * @return Step as a decimal.
 */
function pip(tickSize: string | null): Decimal {
  return tickSize && Decimal.isValid(tickSize) && Number(tickSize) > 0
    ? Decimal.parse(tickSize)
    : Decimal.parse('0.01');
}

/**
 * Reads a decimal-ish value as a decimal string.
 * @param value Candidate.
 * @param fallback Value when unreadable.
 * @return Decimal string.
 */
function decimalText(value: unknown, fallback: string): string {
  return coefficient(value) ?? fallback;
}

/**
 * Reads a position drawing's plan.
 * @param doc Long or short position drawing.
 * @param tickSize Instrument tick size, or null.
 * @return Plan.
 */
export function readPosition(
  doc: DrawingDocument,
  tickSize: string | null
): DrawingPosition {
  const side = kindOf(doc.tool_id) === 'short-position' ? 'short' : 'long';
  const entry = doc.anchors[0]?.price ?? '0';
  if (isReference(doc)) {
    const s = referenceStyleOf(doc);
    const step = pip(tickSize);
    const e = Decimal.parse(entry);
    const profit = step.mul(Decimal.parse(decimalText(s.profitLevel, '0')));
    const loss = step.mul(Decimal.parse(decimalText(s.stopLevel, '0')));
    const money = s.riskDisplayMode === 'money';
    return {
      side,
      entry,
      target: (side === 'long' ? e.add(profit) : e.sub(profit)).toString(),
      stop: (side === 'long' ? e.sub(loss) : e.add(loss)).toString(),
      account: decimalText(s.accountSize, '1000'),
      risk: money
        ? decimalText(s.riskAmount, '0')
        : decimalText(s.riskPercent, '25'),
      riskIsPercent: !money,
      lot: decimalText(s.lotSize, '1'),
      alwaysShowStats: bool(s.showStats, false),
    };
  }
  const props = propsOf(doc);
  const sizing =
    props.sizing && typeof props.sizing === 'object'
      ? (props.sizing as Record<string, unknown>)
      : {};
  return {
    side,
    entry,
    target: doc.anchors[1]?.price ?? entry,
    stop: doc.anchors[2]?.price ?? entry,
    account: decimalText(sizing.account, '10000'),
    risk: decimalText(sizing.risk, '1'),
    riskIsPercent: bool(sizing.risk_is_percent, true),
    lot: decimalText(sizing.lot, '0'),
    alwaysShowStats: bool(props.stats, false),
  };
}

/**
 * Returns a position drawing with a new plan. Prices must be decimal
 * strings; a target or stop on the wrong side of the entry is refused.
 * @param doc Long or short position drawing.
 * @param plan Plan to store.
 * @param tickSize Instrument tick size, or null.
 * @return New document.
 * @throws `Error` with a message for the user when a value is invalid.
 */
export function withPosition(
  doc: DrawingDocument,
  plan: DrawingPosition,
  tickSize: string | null
): DrawingDocument {
  for (const [label, value] of [
    ['Entry', plan.entry],
    ['Take profit', plan.target],
    ['Stop loss', plan.stop],
    ['Account size', plan.account],
    ['Risk', plan.risk],
    ['Lot size', plan.lot],
  ] as const) {
    if (!Decimal.isValid(value)) {
      throw new Error(
        translate('{{label}} must be a number.', 'shell', {
          label: translate(label),
        })
      );
    }
  }
  const e = Decimal.parse(plan.entry);
  const t = Decimal.parse(plan.target);
  const s = Decimal.parse(plan.stop);
  const long = plan.side === 'long';
  const reward = long ? t.sub(e) : e.sub(t);
  const risk = long ? e.sub(s) : s.sub(e);
  if (reward.isNegative() || reward.isZero()) {
    throw new Error(
      long
        ? translate('Take profit must be above the entry.')
        : translate('Take profit must be below the entry.')
    );
  }
  if (risk.isNegative() || risk.isZero()) {
    throw new Error(
      long
        ? translate('Stop loss must be below the entry.')
        : translate('Stop loss must be above the entry.')
    );
  }
  const [first, ...rest] = doc.anchors;
  const entryAnchor = first ? {...first, price: plan.entry} : undefined;
  if (isReference(doc)) {
    const step = pip(tickSize);
    const ticks = (d: Decimal) => Number(d.div(step).toFixed(0));
    const next = withReferenceStyle(doc, {
      profitLevel: ticks(reward),
      stopLevel: ticks(risk),
      accountSize: Number(plan.account),
      lotSize: Number(plan.lot),
      riskDisplayMode: plan.riskIsPercent ? 'percents' : 'money',
      ...(plan.riskIsPercent
        ? {riskPercent: Number(plan.risk)}
        : {riskAmount: Number(plan.risk)}),
      showStats: plan.alwaysShowStats,
    });
    return {...next, anchors: entryAnchor ? [entryAnchor, ...rest] : []};
  }
  const target = doc.anchors[1];
  const stop = doc.anchors[2];
  return {
    ...doc,
    anchors:
      entryAnchor && target && stop
        ? [
            entryAnchor,
            {...target, price: plan.target},
            {...stop, price: plan.stop},
          ]
        : doc.anchors,
    props: {
      ...propsOf(doc),
      sizing: {
        account: plan.account,
        risk: plan.risk,
        risk_is_percent: plan.riskIsPercent,
        lot: plan.lot,
      },
      stats: plan.alwaysShowStats,
    },
  };
}

/**
 * Returns the coordinate fields a tool shows: price only for horizontal
 * lines and rays, time only for vertical lines and time-based tools,
 * both otherwise.
 * @param toolId Tool id.
 * @param index Anchor index.
 * @return Which fields the anchor has.
 */
export function coordinateFields(
  toolId: string,
  index: number
): {time: boolean; price: boolean} {
  const kind = kindOf(toolId);
  if (kind === 'horizontal-line') return {time: false, price: true};
  if (
    kind === 'vertical-line' ||
    kind === 'fib-time-zone' ||
    kind === 'fib-time-zones' ||
    kind === 'date-range' ||
    kind === 'fixed-range-volume-profile' ||
    kind === 'anchored-volume-profile' ||
    kind === 'anchored-vwap' ||
    kind === 'regression-channel'
  ) {
    return {time: true, price: false};
  }
  if ((kind === 'long-position' || kind === 'short-position') && index > 0) {
    // Target and stop are edited in the position panel.
    return {time: false, price: false};
  }
  return {time: true, price: true};
}

/**
 * Returns the start of the bar containing a time (a typed time moves to
 * its bar's open).
 * @param timeMs Time, UTC epoch ms.
 * @param bars Bar start times, ascending.
 * @param durationMs Bar duration for times outside the loaded bars.
 * @return Bar start.
 */
export function barOpenAt(
  timeMs: number,
  bars: readonly number[],
  durationMs: number
): number {
  const first = bars[0];
  const last = bars.at(-1);
  if (first === undefined || last === undefined || timeMs < first) {
    return durationMs > 0
      ? Math.floor(timeMs / durationMs) * durationMs
      : timeMs;
  }
  if (timeMs >= last) {
    return last + Math.floor((timeMs - last) / durationMs) * durationMs;
  }
  let low = 0;
  let high = bars.length - 1;
  while (low < high) {
    const mid = (low + high + 1) >>> 1;
    if ((bars[mid] ?? Infinity) <= timeMs) low = mid;
    else high = mid - 1;
  }
  return bars[low] ?? timeMs;
}

/**
 * Steps a price by whole ticks (↑/↓ in a price field).
 * @param price Price as typed.
 * @param ticks Ticks to add (negative steps down).
 * @param tickSize Tick size, or null (steps of 0.01).
 * @return New price as a decimal string, or the input when unreadable.
 */
export function stepPrice(
  price: string,
  ticks: number,
  tickSize: string | null
): string {
  if (!Decimal.isValid(price)) return price;
  return Decimal.parse(price)
    .add(pip(tickSize).mul(Decimal.parse(String(ticks))))
    .toString();
}
