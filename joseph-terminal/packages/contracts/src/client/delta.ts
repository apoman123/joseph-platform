/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Applies the market engine's structural study-result patches.
 *
 * A node is `{$v: value}` (replace), `{$o: {key: node}, $d: [key]}` (patch,
 * add and delete object keys) or `{$l: length, $p: {index: node}}` (resize a
 * list, patch or add items). An empty object leaves the value unchanged.
 */

/** One patch node, as sent in a study batch entry. */
export type ResultPatch = Readonly<Record<string, unknown>>;

/**
 * Tells whether a value is a plain JSON object.
 * @param value Any JSON value.
 * @return True for non-null, non-array objects.
 */
function isObject(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

/**
 * Applies a patch without modifying the base; unchanged parts are shared.
 * @param base JSON value the patch was made against.
 * @param patch Patch node.
 * @return The patched value.
 * @throws Error When the patch does not fit the base.
 */
export function applyResultPatch(base: unknown, patch: ResultPatch): unknown {
  if (Object.keys(patch).length === 0) return base;
  if ('$v' in patch) return patch.$v;
  if ('$o' in patch && isObject(base) && isObject(patch.$o)) {
    const removed = new Set(Array.isArray(patch.$d) ? patch.$d : []);
    const value: Record<string, unknown> = {};
    for (const [key, item] of Object.entries(base)) {
      if (!removed.has(key)) value[key] = item;
    }
    for (const [key, node] of Object.entries(patch.$o)) {
      if (!isObject(node)) throw new Error('Invalid study patch node');
      value[key] = applyResultPatch(base[key], node);
    }
    return value;
  }
  if (
    '$l' in patch &&
    Array.isArray(base) &&
    typeof patch.$l === 'number' &&
    Number.isInteger(patch.$l) &&
    patch.$l >= 0 &&
    isObject(patch.$p)
  ) {
    const length = patch.$l;
    const items: unknown[] = base.slice(0, length);
    while (items.length < length) {
      items.push(null);
    }
    for (const [index, node] of Object.entries(patch.$p)) {
      const position = Number(index);
      if (
        !Number.isInteger(position) ||
        position < 0 ||
        position >= length ||
        !isObject(node)
      ) {
        throw new Error('Invalid study patch node');
      }
      items[position] = applyResultPatch(base[position], node);
    }
    return items;
  }
  throw new Error('Study patch does not fit its base');
}
