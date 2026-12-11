/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Tests of the group edits: each is one undo entry and skips
 * locked drawings where the lock rule says so.
 */

import type {DrawingDocument} from '@joseph/contracts';
import {describe, expect, it} from 'vitest';
import {createDrawing} from './document';
import {
  applyDrawingLook,
  patchDrawingProps,
  removeAllDrawings,
  restyleDrawings,
  setDrawingIntervals,
  setDrawingsFlags,
} from './editing';
import {onlyTimeframe} from './intervals';
import {DrawingStore} from './store';

/**
 * Returns a test drawing.
 * @param id Drawing id.
 * @param locked Whether it is locked.
 * @return Document.
 */
function doc(id: string, locked = false): DrawingDocument {
  return {
    ...createDrawing({
      toolId: 'trendline',
      toolVersion: 1,
      instrumentId: 'mock:perp:BTCUSD',
      timeframe: null,
      anchors: [
        {time_ms: 1, price: '1'},
        {time_ms: 2, price: '2'},
      ],
      style: {color: '#ffffff', line_width: 1, line_style: 'solid'},
      text: 'note',
      zIndex: 1,
      nowMs: 1,
      newId: () => id,
    }),
    locked,
  };
}

/**
 * Returns a store with drawings a, b and a locked c.
 * @return Store.
 */
function store(): DrawingStore {
  return new DrawingStore({
    drawings: [doc('a'), doc('b'), doc('c', true)],
    opaque: [],
  });
}

describe('group edits', () => {
  it('restyles the unlocked drawings as one entry', () => {
    const s = store();
    expect(restyleDrawings(s, ['a', 'b', 'c'], {color: '#00ff00'}, 2)).toEqual([
      'a',
      'b',
    ]);
    expect(s.find('c')?.style.color).toBe('#ffffff');
    s.undo();
    expect(s.find('a')?.style.color).toBe('#ffffff');
    expect(s.canUndo()).toBe(false);
  });

  it('locks and unlocks several drawings at once', () => {
    const s = store();
    setDrawingsFlags(s, ['a', 'b', 'c'], {locked: true}, 2);
    expect(s.get().drawings.every(d => d.locked)).toBe(true);
    s.undo();
    expect(s.find('a')?.locked).toBe(false);
    expect(s.find('c')?.locked).toBe(true);
  });

  it('sets interval visibility and refuses locked drawings', () => {
    const s = store();
    expect(setDrawingIntervals(s, ['a', 'c'], onlyTimeframe('4h'), 2)).toEqual([
      'a',
    ]);
    expect(s.find('a')?.intervals?.hours).toEqual({
      enabled: true,
      from: 4,
      to: 4,
    });
  });

  it('patches props with any JSON value and removes keys', () => {
    const s = store();
    patchDrawingProps(s, 'a', {levels: [{coeff: 0.5}], gone: undefined}, 2);
    expect(s.find('a')?.props).toEqual({levels: [{coeff: 0.5}]});
  });

  it('applies a template, keeping text unless it carries text', () => {
    const s = store();
    applyDrawingLook(
      s,
      ['a'],
      {style: {line_width: 4}, props: {stats: true}},
      2
    );
    expect(s.find('a')).toMatchObject({
      text: 'note',
      style: {line_width: 4, color: '#ffffff'},
      props: {stats: true},
    });
    applyDrawingLook(s, ['b'], {style: {}, props: {}, text: 'kept'}, 2);
    expect(s.find('b')?.text).toBe('kept');
  });

  it('removes every unlocked drawing as one entry', () => {
    const s = store();
    expect(removeAllDrawings(s)).toEqual(['a', 'b']);
    expect(s.get().drawings.map(d => d.drawing_id)).toEqual(['c']);
    s.undo();
    expect(s.get().drawings).toHaveLength(3);
  });
});
