/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Squarified treemap layout (Bruls, Huizing and van Wijk,
 * "Squarified Treemaps", 2000) and the nested group › industry › tile
 * layout of the heatmap, in CSS pixels.
 *
 * Items are laid out largest first. Each row (strip) of items is grown
 * while adding the next item does not make the row's worst aspect ratio
 * worse, then fixed along the shorter side of the remaining rectangle.
 * Areas are exactly proportional to the weights, rectangles never overlap
 * and stay inside the box.
 */

/** A rectangle in CSS pixels. */
export interface Box {
  /** Left edge. */
  x: number;
  /** Top edge. */
  y: number;
  /** Width, never negative. */
  w: number;
  /** Height, never negative. */
  h: number;
}

/** A weighted item to lay out. */
export interface Weighted<T> {
  /** Payload carried through the layout. */
  item: T;
  /** Positive finite weight; others are dropped. */
  weight: number;
}

/** A laid-out item. */
export interface Placed<T> {
  /** Payload. */
  item: T;
  /** Rectangle. */
  box: Box;
}

/**
 * Computes four coordinates per positive weight, in input order.
 * @param weights Positive finite tile weights.
 * @param width Available width in CSS pixels.
 * @param height Available height in CSS pixels.
 * @return Packed left, top, width and height in CSS pixels.
 */
export type TreemapGeometry = (
  weights: Float64Array,
  width: number,
  height: number
) => Float64Array;

/**
 * Worst aspect ratio of a row laid along a side (Bruls et al., eq. 1).
 * @param areas Row areas.
 * @param side Length of the side the row is laid along.
 * @return Largest of max(w/h, h/w) over the row.
 */
function worst(areas: readonly number[], side: number): number {
  let sum = 0;
  let max = 0;
  let min = Infinity;
  for (const area of areas) {
    sum += area;
    if (area > max) max = area;
    if (area < min) min = area;
  }
  if (sum <= 0 || side <= 0) return Infinity;
  const side2 = side * side;
  const sum2 = sum * sum;
  return Math.max((side2 * max) / sum2, sum2 / (side2 * min));
}

/**
 * Places items with the optional Rust/Wasm geometry. Any failure (a thrown
 * error, a result of the wrong length or a non-finite or negative value)
 * returns null, so the caller falls back to the TypeScript layout.
 * @param kept Items with positive finite weights, in layout order.
 * @param box Available rectangle with a positive size.
 * @param geometry Rust/Wasm rectangle layout.
 * @return One rectangle per item, or null when the result is unusable.
 */
function placeWithGeometry<T>(
  kept: ReadonlyArray<Weighted<T>>,
  box: Box,
  geometry: TreemapGeometry
): Array<Placed<T>> | null {
  let values: number[];
  try {
    values = Array.from(
      geometry(
        Float64Array.from(kept, row => row.weight),
        box.w,
        box.h
      )
    );
  } catch {
    return null;
  }
  // Every value must be finite, and widths and heights (the third and
  // fourth value of each tile) must not be negative.
  const valid =
    values.length === kept.length * 4 &&
    values.every(
      (value, i) => Number.isFinite(value) && (i % 4 < 2 || value >= 0)
    );
  if (!valid) return null;
  return kept.map(({item}, i) => {
    const [x = 0, y = 0, w = 0, h = 0] = values.slice(i * 4, i * 4 + 4);
    return {item, box: {x: box.x + x, y: box.y + y, w, h}};
  });
}

/**
 * Squarifies weighted items into a box. Items with a non-positive or
 * non-finite weight are omitted; the rest are sorted by weight, largest
 * first (ties keep their input order).
 * @param rows Items and weights; the array is not mutated.
 * @param box Available rectangle.
 * @param geometry Optional Rust/Wasm renderer for the packed rectangles;
 *     when it throws or returns unusable values the TypeScript layout runs.
 * @return One rectangle per kept item, in layout (descending) order.
 */
export function squarify<T>(
  rows: ReadonlyArray<Weighted<T>>,
  box: Box,
  geometry?: TreemapGeometry
): Array<Placed<T>> {
  const kept = rows
    .map((row, index) => ({...row, index}))
    .filter(row => Number.isFinite(row.weight) && row.weight > 0)
    .sort((a, b) => b.weight - a.weight || a.index - b.index);
  const total = kept.reduce((sum, row) => sum + row.weight, 0);
  const out: Array<Placed<T>> = [];
  if (!kept.length || box.w <= 0 || box.h <= 0) {
    return kept.map(row => ({item: row.item, box: {...box, w: 0, h: 0}}));
  }
  if (geometry) {
    const placed = placeWithGeometry(kept, box, geometry);
    if (placed) return placed;
  }
  const scale = (box.w * box.h) / total;
  const areas = kept.map(row => row.weight * scale);
  let rect = {...box};
  let start = 0;
  while (start < kept.length) {
    const side = Math.min(rect.w, rect.h);
    let end = start + 1;
    while (
      end < kept.length &&
      worst(areas.slice(start, end + 1), side) <=
        worst(areas.slice(start, end), side)
    ) {
      end += 1;
    }
    // The last row takes the whole remaining rectangle, so rounding never
    // leaves a sliver outside the box.
    const rowAreas = areas.slice(start, end);
    const rowItems = kept.slice(start, end).map(row => row.item);
    const rowSum = rowAreas.reduce((a, b) => a + b, 0);
    const last = end === kept.length;
    if (rect.w >= rect.h) {
      // A column on the left of the remaining rectangle.
      const width = last ? rect.w : Math.min(rect.w, rowSum / rect.h);
      let y = rect.y;
      rowAreas.forEach((area, offset) => {
        const tail = offset === rowAreas.length - 1;
        const height = tail ? rect.y + rect.h - y : area / width;
        out.push({
          item: rowItems[offset] as T,
          box: {x: rect.x, y, w: width, h: Math.max(0, height)},
        });
        y += height;
      });
      rect = {x: rect.x + width, y: rect.y, w: rect.w - width, h: rect.h};
    } else {
      // A row along the top.
      const height = last ? rect.h : Math.min(rect.h, rowSum / rect.w);
      let x = rect.x;
      rowAreas.forEach((area, offset) => {
        const tail = offset === rowAreas.length - 1;
        const width = tail ? rect.x + rect.w - x : area / height;
        out.push({
          item: rowItems[offset] as T,
          box: {x, y: rect.y, w: Math.max(0, width), h: height},
        });
        x += width;
      });
      rect = {x: rect.x, y: rect.y + height, w: rect.w, h: rect.h - height};
    }
    start = end;
  }
  return out;
}

/**
 * Shrinks a box on every side.
 * @param box Box.
 * @param by Inset in pixels.
 * @return Inset box (never negative).
 */
export function inset(box: Box, by: number): Box {
  return {
    x: box.x + by,
    y: box.y + by,
    w: Math.max(0, box.w - 2 * by),
    h: Math.max(0, box.h - 2 * by),
  };
}

/** A tile reference with its weight. */
export interface TileWeight {
  /** Index of the tile in the caller's tile array. */
  index: number;
  /** Positive size weight. */
  weight: number;
}

/** Tiles of one industry (or the single unnamed level of a group). */
export interface IndustryInput {
  /** Industry name, or null when the group has one level. */
  name: string | null;
  /** Its tiles. */
  tiles: readonly TileWeight[];
}

/** One group (sector, asset class) or the single flat group. */
export interface GroupInput {
  /** Group name, or null for a flat map. */
  name: string | null;
  /** Industries of the group. */
  industries: readonly IndustryInput[];
}

/** A laid-out group frame. */
export interface GroupLayout {
  /** Group name, or null for a flat map. */
  name: string | null;
  /** Whole frame including the header. */
  box: Box;
  /** Header label strip, or null when the frame is too small for one. */
  header: Box | null;
  /** Industry rectangles inside the frame (thin separators between). */
  industries: Array<{name: string | null; box: Box}>;
}

/** A laid-out tile. */
export interface TileLayout {
  /** Index of the tile in the caller's tile array. */
  index: number;
  /** Tile rectangle (already inset by the tile gap). */
  box: Box;
  /** Group name, or null. */
  group: string | null;
  /** Industry name, or null. */
  industry: string | null;
}

/** Complete layout of a heatmap. */
export interface HeatmapLayout {
  /** Group frames, largest first. */
  groups: GroupLayout[];
  /** Tiles, in layout order. */
  tiles: TileLayout[];
}

/** Layout spacing in CSS pixels. */
export interface LayoutOptions {
  /** Height of a group's header strip. */
  headerHeight: number;
  /** Gap between group frames. */
  groupGap: number;
  /** Gap between industries of a group. */
  industryGap: number;
  /** Gap between tiles. */
  tileGap: number;
  /** Place groups too small for a heading beneath the main map. */
  overflowGroups?: boolean;
}

/** Default spacing: a 18 px header, 2/1/1 px gaps. */
export const DEFAULT_LAYOUT: LayoutOptions = {
  headerHeight: 18,
  groupGap: 2,
  industryGap: 1,
  tileGap: 0.5,
};

/**
 * Sums a list of tile weights.
 * @param tiles Tiles.
 * @return Total weight.
 */
function total(tiles: readonly TileWeight[]): number {
  return tiles.reduce((sum, tile) => sum + tile.weight, 0);
}

/**
 * Fits the main groups inside the viewport and lays out smaller groups below.
 * @param rows Named groups with positive weights.
 * @param box Main viewport in CSS pixels.
 * @param options Header and frame spacing.
 * @param geometry Optional Rust rectangle layout.
 * @return Group rectangles in their visual order across both areas.
 */
function placeGroups(
  rows: ReadonlyArray<Weighted<GroupInput>>,
  box: Box,
  options: LayoutOptions,
  geometry?: TreemapGeometry
): Array<Placed<GroupInput>> {
  const main = squarify(rows, box, geometry);
  const minWidth = 64 + options.groupGap;
  const minHeight = options.headerHeight * 3 + options.groupGap;
  const fits = ({box: group}: Placed<GroupInput>) =>
    group.w >= minWidth && group.h >= minHeight;
  if (!options.overflowGroups || box.w < minWidth || main.every(fits)) {
    return main;
  }
  const weights = rows
    .filter(row => Number.isFinite(row.weight) && row.weight > 0)
    .sort((left, right) => right.weight - left.weight);
  let count = weights.length;
  let top = main;
  while (count > 1 && !top.every(fits)) {
    count -= 1;
    top = squarify(weights.slice(0, count), box, geometry);
  }
  if (count >= weights.length) return top;

  const lower = weights.slice(count);
  const placeBelow = (height: number) =>
    squarify(lower, {...box, y: box.y + box.h, h: height}, geometry);
  let height = Math.max(box.h / 4, minHeight * 2);
  let overflow = placeBelow(height);
  while (height < box.h * 2 && !overflow.every(fits)) {
    height = Math.min(box.h * 2, height * 1.25);
    overflow = placeBelow(height);
  }
  return [...top, ...overflow];
}

/**
 * Lays out groups of industries of tiles. Named groups get a header strip
 * when their frame is at least three header heights tall and 48 px wide.
 * @param groups Groups (a single unnamed group for a flat map).
 * @param box Available rectangle in CSS pixels.
 * @param options Spacing.
 * @param geometry Optional Rust/Wasm geometry exposed by the terminal build.
 * @return Group frames and tile rectangles.
 */
export function layoutHeatmap(
  groups: readonly GroupInput[],
  box: Box,
  options: LayoutOptions = DEFAULT_LAYOUT,
  geometry?: TreemapGeometry
): HeatmapLayout {
  const out: HeatmapLayout = {groups: [], tiles: []};
  const flat = groups.length === 1 && groups[0]?.name === null;
  const frames = placeGroups(
    groups.map(group => ({
      item: group,
      weight: group.industries.reduce((sum, row) => sum + total(row.tiles), 0),
    })),
    box,
    options,
    geometry
  );
  for (const frame of frames) {
    const group = frame.item;
    const outer = flat ? frame.box : inset(frame.box, options.groupGap / 2);
    const header =
      group.name !== null &&
      outer.h >= options.headerHeight * 3 &&
      outer.w >= 48
        ? {...outer, h: options.headerHeight}
        : null;
    const body = header
      ? {...outer, y: outer.y + header.h, h: outer.h - header.h}
      : outer;
    const layout: GroupLayout = {
      name: group.name,
      box: outer,
      header,
      industries: [],
    };
    const industries = squarify(
      group.industries.map(row => ({item: row, weight: total(row.tiles)})),
      body,
      geometry
    );
    for (const industry of industries) {
      const area =
        industries.length > 1
          ? inset(industry.box, options.industryGap / 2)
          : industry.box;
      layout.industries.push({name: industry.item.name, box: area});
      for (const tile of squarify(
        industry.item.tiles.map(row => ({item: row, weight: row.weight})),
        area,
        geometry
      )) {
        out.tiles.push({
          index: tile.item.index,
          box: inset(tile.box, options.tileGap),
          group: group.name,
          industry: industry.item.name,
        });
      }
    }
    out.groups.push(layout);
  }
  return out;
}
