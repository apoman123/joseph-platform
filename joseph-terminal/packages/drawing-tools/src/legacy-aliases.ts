/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Hidden aliases that open drawings stored under the
 * `reference.*` ids first-party tools replaced (cross line, flat
 * top/bottom, Schiff pitchforks, info line, Elliott triangle, volume
 * profiles, date ranges, highlighter, callout, price label, arrow marks)
 * without the `lightweight-charts-drawing` package.
 *
 * An alias paints, hit-tests and edits through the first-party tool. The
 * tool sees a *view* of the stored document: first-party style fields and
 * props win, and the ones the document lacks are read from the upstream
 * settings in `props.reference_style` (text colour, font size, bold,
 * italic, label placement, fill, extension, price labels, stats, profile
 * rows and colours). The stored document itself is never rewritten by the
 * view: moves and handle drags change only its anchors, and style edits
 * write first-party fields next to the untouched reference props.
 */

import type {DrawingDocument, DrawingStyle} from '@joseph/contracts';
import type {ToolPlugin} from '@joseph/drawing-core';
import {arrowMarkDownTool, arrowMarkUpTool} from './arrow-mark';
import {calloutTool} from './callout';
import {crossLineTool} from './cross-line';
import {datePriceRangeTool, dateRangeTool} from './date-range';
import {elliottTriangleTool} from './elliott-triangle';
import {flatTopBottomTool} from './flat-top-bottom';
import {highlighterTool} from './highlighter';
import {modifiedSchiffPitchforkTool, schiffPitchforkTool} from './pitchfork';
import {priceLabelTool} from './price-label';
import {infoLineTool} from './trendline';
import {
  anchoredVolumeProfileTool,
  fixedRangeVolumeProfileTool,
} from './volume-profile';

/** How an alias reads the upstream settings. */
interface AliasOptions {
  /**
   * Whether the upstream `textColor` becomes `style.text_color`. Off where
   * the upstream text sits on a coloured plate the first-party tool does
   * not draw (it would vanish on the chart background).
   */
  textColor?: boolean;
  /** Props the reference kind implies when neither side sets them. */
  props?: Readonly<Record<string, unknown>>;
}

/**
 * Converts an upstream colour to a contract colour.
 * @param value `#rgb`, `#rrggbb`, `#rrggbbaa`, `rgb()` or `rgba()` text.
 * @param transparency Upstream transparency, 0 (opaque) to 100, or
 *     undefined to keep the colour's own alpha.
 * @return `#rrggbb` or `#rrggbbaa`, or undefined for anything else.
 */
export function contractColor(
  value: unknown,
  transparency?: unknown
): string | undefined {
  if (typeof value !== 'string') return undefined;
  let rgb: number[] | null = null;
  let alpha = 1;
  const text = value.trim().toLowerCase();
  const hex = /^#([0-9a-f]{3}|[0-9a-f]{6}|[0-9a-f]{8})$/.exec(text)?.[1];
  if (hex) {
    const full =
      hex.length === 3
        ? hex
            .split('')
            .map(c => c + c)
            .join('')
        : hex;
    rgb = [0, 2, 4].map(i => parseInt(full.slice(i, i + 2), 16));
    if (full.length === 8) alpha = parseInt(full.slice(6, 8), 16) / 255;
  } else {
    const match =
      /^rgba?\(\s*(\d+)\s*,\s*(\d+)\s*,\s*(\d+)\s*(?:,\s*([\d.]+)\s*)?\)$/.exec(
        text
      );
    if (match) {
      rgb = [match[1], match[2], match[3]].map(n => Math.min(255, Number(n)));
      if (match[4] !== undefined) alpha = Math.min(1, Number(match[4]));
    }
  }
  if (!rgb) return undefined;
  if (typeof transparency === 'number' && Number.isFinite(transparency)) {
    alpha = Math.max(0, Math.min(100, 100 - transparency)) / 100;
  }
  const byte = (n: number) => Math.round(n).toString(16).padStart(2, '0');
  const base = `#${rgb.map(byte).join('')}`;
  return alpha >= 1 ? base : `${base}${byte(alpha * 255)}`;
}

/**
 * Returns a value when it is a plain object.
 * @param value Candidate.
 * @return The object, or an empty one.
 */
function record(value: unknown): Record<string, unknown> {
  return value && typeof value === 'object' && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : {};
}

/**
 * Returns the document a first-party tool sees for a stored reference
 * drawing: first-party fields as stored, the missing ones filled from
 * `props.reference_style`.
 * @param doc Stored document.
 * @param options How this kind reads the upstream settings.
 * @return View; `doc` itself is not modified.
 */
export function referenceView(
  doc: DrawingDocument,
  options: AliasOptions = {}
): DrawingDocument {
  const props = record(doc.props);
  const upstream = record(props.reference_style);
  const style: DrawingStyle = {...doc.style};
  if (style.text_color === undefined && options.textColor !== false) {
    const color = contractColor(upstream.textColor);
    if (color) style.text_color = color;
  }
  if (style.font_size === undefined && typeof upstream.fontSize === 'number') {
    style.font_size = Math.max(8, Math.min(48, Math.round(upstream.fontSize)));
  }
  if (style.fill_color === undefined && upstream.fillBackground !== false) {
    const fill = contractColor(upstream.backgroundColor, upstream.transparency);
    if (fill) style.fill_color = fill;
  }
  for (const [key, from] of [
    ['extend_left', 'extendLeft'],
    ['extend_right', 'extendRight'],
    ['show_labels', 'showPriceLabels'],
  ] as const) {
    if (style[key] === undefined && typeof upstream[from] === 'boolean') {
      style[key] = upstream[from];
    }
  }
  const vp = record(upstream.vp);
  if (style.fill_color === undefined) {
    const down = contractColor(vp.downColor);
    if (down) style.fill_color = down;
  }
  const next: Record<string, unknown> = {...options.props, ...props};
  for (const [key, from] of [
    ['bold', 'bold'],
    ['italic', 'italic'],
    ['text_align', 'horzLabelsAlign'],
    ['text_valign', 'vertLabelsAlign'],
    ['stats', 'showStats'],
  ] as const) {
    if (props[key] === undefined && upstream[from] !== undefined) {
      next[key] = upstream[from];
    }
  }
  if (props.rows === undefined && typeof vp.rows === 'number') {
    next.rows = vp.rows;
  }
  return {...doc, style, props: next};
}

/**
 * Builds the hidden alias of a first-party tool for a reference id.
 * @param toolId Stored `reference.*` id.
 * @param tool First-party tool that draws it.
 * @param options How the kind reads the upstream settings.
 * @return Plugin registered under `toolId`, hidden from the toolbar.
 */
export function legacyAlias(
  toolId: string,
  tool: ToolPlugin,
  options: AliasOptions = {}
): ToolPlugin {
  const view = (doc: DrawingDocument) => referenceView(doc, options);
  const {moveHandle, edit, describe, dataRows} = tool;
  return {
    manifest: {...tool.manifest, id: toolId, hidden: true},
    defaultStyle: palette => tool.defaultStyle(palette),
    render: (ctx, doc, transform, state) =>
      void tool.render(ctx, view(doc), transform, state),
    hitTest: (doc, transform, point, tolerance, series) =>
      tool.hitTest(view(doc), transform, point, tolerance, series),
    ...(moveHandle
      ? {
          moveHandle: (doc, handleIndex, anchor) =>
            moveHandle(view(doc), handleIndex, anchor),
        }
      : {}),
    ...(edit
      ? {
          // Only the geometry comes back: the view's settings stay a view.
          edit: (doc, drag, context) => {
            const patch = edit(view(doc), drag, context);
            return patch?.anchors ? {anchors: patch.anchors} : null;
          },
        }
      : {}),
    ...(describe
      ? {describe: (doc, context) => describe(view(doc), context)}
      : {}),
    ...(dataRows
      ? {
          dataRows: (doc, barStartMs, context) =>
            dataRows(view(doc), barStartMs, context),
        }
      : {}),
  };
}

/**
 * Hidden aliases for the reference ids first-party tools replaced (see
 * `REPLACED_REFERENCE_KINDS`).
 */
export const LEGACY_ALIAS_TOOLS: readonly ToolPlugin[] = [
  legacyAlias('reference.cross-line', crossLineTool, {textColor: false}),
  legacyAlias('reference.flat-top-bottom', flatTopBottomTool),
  legacyAlias('reference.schiff-pitchfork', schiffPitchforkTool, {
    props: {fork: 'schiff'},
  }),
  legacyAlias(
    'reference.modified-schiff-pitchfork',
    modifiedSchiffPitchforkTool,
    {
      props: {fork: 'modified-schiff'},
    }
  ),
  legacyAlias('reference.info-line', infoLineTool, {props: {stats: true}}),
  legacyAlias('reference.elliott-triangle', elliottTriangleTool),
  legacyAlias(
    'reference.fixed-range-volume-profile',
    fixedRangeVolumeProfileTool
  ),
  legacyAlias('reference.anchored-volume-profile', anchoredVolumeProfileTool),
  legacyAlias('reference.date-range', dateRangeTool, {textColor: false}),
  legacyAlias('reference.date-and-price-range', datePriceRangeTool, {
    textColor: false,
  }),
  legacyAlias('reference.highlighter', highlighterTool),
  legacyAlias('reference.callout', calloutTool),
  legacyAlias('reference.price-label', priceLabelTool),
  legacyAlias('reference.arrow-mark-up', arrowMarkUpTool),
  legacyAlias('reference.arrow-mark-down', arrowMarkDownTool),
];
