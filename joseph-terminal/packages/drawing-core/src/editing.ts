/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Object-list and style-editor operations as undoable store
 * commands: z-order changes, style patches, text edits, visibility and
 * locking. Each operation is one history entry.
 */

import type {
  DrawingDocument,
  DrawingStyle,
  StudyIntervals,
} from '@joseph/contracts';
import {translate} from '@joseph/i18n';
import type {DrawingStore} from './store';

/** Z-order moves offered by the object list. */
// eslint-disable-next-line @typescript-eslint/naming-convention -- "Z order" is two words: Z + Order.
export type ZOrderMove = 'forward' | 'backward' | 'front' | 'back';

/**
 * Sequence that gives each multi-document edit its own merge key, so the
 * updates of one reorder become one undo entry but two reorders never
 * merge.
 */
let editSeq = 0;

/**
 * Computes new z indices for a move. Drawings are renumbered 1..n in their
 * current order first, so ties and gaps never block a move.
 * @param drawings Drawings in z order (ascending).
 * @param id Id of the drawing to move.
 * @param move One step forward or backward, or all the way to the front or
 *     back.
 * @return New z index per drawing id (only changed entries; empty when the
 *     id is unknown or nothing changes).
 */
export function zOrderChanges(
  drawings: readonly DrawingDocument[],
  id: string,
  move: ZOrderMove
): Map<string, number> {
  const order = [...drawings].map(d => d.drawing_id);
  const index = order.indexOf(id);
  const changes = new Map<string, number>();
  if (index < 0) return changes;
  order.splice(index, 1);
  const target =
    move === 'front'
      ? order.length
      : move === 'back'
        ? 0
        : move === 'forward'
          ? Math.min(order.length, index + 1)
          : Math.max(0, index - 1);
  order.splice(target, 0, id);
  order.forEach((drawingId, i) => {
    const doc = drawings.find(d => d.drawing_id === drawingId);
    if (doc && doc.z_index !== i + 1) changes.set(drawingId, i + 1);
  });
  return changes;
}

/**
 * Moves a drawing in z order as one undo entry (allowed on locked
 * drawings).
 * @param store Drawing store.
 * @param id Drawing id.
 * @param move One step forward or backward, or to the front or back.
 * @param nowMs Update time in epoch ms.
 * @return True when any z index changed.
 */
export function reorderDrawing(
  store: DrawingStore,
  id: string,
  move: ZOrderMove,
  nowMs: number
): boolean {
  const changes = zOrderChanges(store.get().drawings, id, move);
  if (changes.size === 0) return false;
  editSeq += 1;
  const mergeKey = `reorder:${editSeq}`;
  for (const [drawingId, zIndex] of changes) {
    store.update(
      drawingId,
      doc => ({...doc, z_index: zIndex, updated_at_ms: nowMs}),
      'Reorder drawing',
      mergeKey
    );
  }
  return true;
}

/**
 * Applies a style patch (color, width, dash, fill, extension, labels).
 * Locked drawings are not restyled.
 * @param store Drawing store.
 * @param id Drawing id.
 * @param patch Style fields to change.
 * @param nowMs Update time in epoch ms.
 * @param mergeKey Optional key merging a continuous edit (color drag).
 * @return True when applied.
 */
export function restyleDrawing(
  store: DrawingStore,
  id: string,
  patch: Partial<DrawingStyle>,
  nowMs: number,
  mergeKey: string | null = null
): boolean {
  return store.update(
    id,
    doc => ({...doc, style: {...doc.style, ...patch}, updated_at_ms: nowMs}),
    'Change drawing style',
    mergeKey
  );
}

/**
 * Replaces a drawing's text (text notes, labels). Locked drawings are not
 * changed.
 * @param store Drawing store.
 * @param id Drawing id.
 * @param text New text, truncated to the schema's 2000-character maximum.
 * @param nowMs Update time in epoch ms.
 * @return True when applied.
 */
export function retextDrawing(
  store: DrawingStore,
  id: string,
  text: string,
  nowMs: number
): boolean {
  return store.update(
    id,
    doc => ({...doc, text: text.slice(0, 2000), updated_at_ms: nowMs}),
    'Edit drawing text'
  );
}

/**
 * Changes tool inputs kept in `props` (for example anchored VWAP bands).
 * Locked drawings are not changed.
 * @param store Drawing store.
 * @param id Drawing id.
 * @param patch Props to set; other props are kept.
 * @param nowMs Update time in epoch ms.
 * @return True when applied.
 */
export function setDrawingInputs(
  store: DrawingStore,
  id: string,
  patch: Readonly<Record<string, string | boolean>>,
  nowMs: number
): boolean {
  return store.update(
    id,
    doc => ({
      ...doc,
      // The generated contract types `props` as `{}`; it is a JSON object.
      props: {...(doc.props as Record<string, unknown> | undefined), ...patch},
      updated_at_ms: nowMs,
    }),
    'Change drawing inputs'
  );
}

/**
 * Shows/hides or locks/unlocks one drawing (allowed on locked drawings).
 * @param store Drawing store.
 * @param id Drawing id.
 * @param flags Flags to set; omitted ones keep their value. The history
 *     label names the lock change when `locked` is given.
 * @param nowMs Update time in epoch ms.
 * @return True when applied.
 */
export function setDrawingFlags(
  store: DrawingStore,
  id: string,
  flags: {visible?: boolean; locked?: boolean},
  nowMs: number
): boolean {
  return store.update(
    id,
    doc => ({...doc, ...flags, updated_at_ms: nowMs}),
    flags.locked !== undefined
      ? flags.locked
        ? 'Lock drawing'
        : 'Unlock drawing'
      : flags.visible
        ? 'Show drawing'
        : 'Hide drawing'
  );
}

/**
 * Applies a style patch to several drawings as one undo entry (the group
 * bar's colour). Locked drawings are skipped.
 * @param store Drawing store.
 * @param ids Drawing ids.
 * @param patch Style fields to change.
 * @param nowMs Update time in epoch ms.
 * @return Ids of the drawings changed.
 */
export function restyleDrawings(
  store: DrawingStore,
  ids: readonly string[],
  patch: Partial<DrawingStyle>,
  nowMs: number
): string[] {
  return store.updateMany(
    ids,
    doc => ({...doc, style: {...doc.style, ...patch}, updated_at_ms: nowMs}),
    'Change drawings style'
  );
}

/**
 * Shows/hides or locks/unlocks several drawings as one undo entry (allowed
 * on locked drawings).
 * @param store Drawing store.
 * @param ids Drawing ids.
 * @param flags Flags to set.
 * @param nowMs Update time in epoch ms.
 * @return Ids of the drawings changed.
 */
export function setDrawingsFlags(
  store: DrawingStore,
  ids: readonly string[],
  flags: {visible?: boolean; locked?: boolean},
  nowMs: number
): string[] {
  return store.updateMany(
    ids,
    doc => ({...doc, ...flags, updated_at_ms: nowMs}),
    flags.locked !== undefined
      ? flags.locked
        ? 'Lock drawings'
        : 'Unlock drawings'
      : flags.visible
        ? 'Show drawings'
        : 'Hide drawings'
  );
}

/**
 * Sets the chart intervals drawings show on, as one undo entry. Locked
 * drawings are not changed (as in the Rust core).
 * @param store Drawing store.
 * @param ids Drawing ids.
 * @param intervals Visibility, or null for every interval.
 * @param nowMs Update time in epoch ms.
 * @return Ids of the drawings changed.
 */
export function setDrawingIntervals(
  store: DrawingStore,
  ids: readonly string[],
  intervals: StudyIntervals | null,
  nowMs: number
): string[] {
  return store.updateMany(
    ids,
    doc => ({...doc, intervals, timeframe: null, updated_at_ms: nowMs}),
    'Change drawing visibility on intervals'
  );
}

/**
 * Replaces tool props of a drawing with any JSON values (levels, sizing,
 * placement). Locked drawings are not changed.
 * @param store Drawing store.
 * @param id Drawing id.
 * @param patch Props to set (undefined removes a key); other props are kept.
 * @param nowMs Update time in epoch ms.
 * @param mergeKey Optional key merging a continuous edit.
 * @return True when applied.
 */
export function patchDrawingProps(
  store: DrawingStore,
  id: string,
  patch: Readonly<Record<string, unknown>>,
  nowMs: number,
  mergeKey: string | null = null
): boolean {
  return store.update(
    id,
    doc => {
      const props: Record<string, unknown> = {
        // The generated contract types `props` as `{}`; it is a JSON object.
        ...(doc.props as Record<string, unknown> | undefined),
      };
      for (const [key, value] of Object.entries(patch)) {
        if (value === undefined) delete props[key];
        else props[key] = value;
      }
      return {...doc, props, updated_at_ms: nowMs};
    },
    translate('Change drawing settings', 'packages'),
    mergeKey
  );
}

/** A drawing look: what a template or a default carries. */
export interface DrawingLook {
  /** Style fields. */
  style: Partial<DrawingStyle>;
  /** Tool props. */
  props: Record<string, unknown>;
  /** Text, when the look keeps text. */
  text?: string | null;
}

/**
 * Applies a look (a template or the tool default) to drawings as one undo
 * entry: style and props are replaced field by field, text only when the
 * look carries it. Locked drawings are skipped.
 * @param store Drawing store.
 * @param ids Drawing ids.
 * @param look Look to apply.
 * @param nowMs Update time in epoch ms.
 * @return Ids of the drawings changed.
 */
export function applyDrawingLook(
  store: DrawingStore,
  ids: readonly string[],
  look: DrawingLook,
  nowMs: number
): string[] {
  return store.updateMany(
    ids,
    doc => ({
      ...doc,
      style: {...doc.style, ...look.style},
      props: {
        ...(doc.props as Record<string, unknown> | undefined),
        ...look.props,
      },
      ...(look.text !== undefined ? {text: look.text} : {}),
      updated_at_ms: nowMs,
    }),
    'Apply drawing template'
  );
}

/**
 * Removes every unlocked drawing of a store as one undo entry ("Remove
 * drawings"); locked drawings stay.
 * @param store Drawing store.
 * @param ids Drawing ids to remove (default: every drawing).
 * @return Ids removed.
 */
export function removeAllDrawings(
  store: DrawingStore,
  ids: readonly string[] = store.get().drawings.map(d => d.drawing_id)
): string[] {
  return store.removeMany(ids, 'Remove drawings');
}
