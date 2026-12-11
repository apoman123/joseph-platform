/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Tests for the hidden aliases of replaced reference kinds and
 * the tool lists the Terminal registers.
 */

import type {DrawingDocument} from '@joseph/contracts';
import {
  DrawingStore,
  ToolRegistry,
  createCommand,
  createDrawing,
  translateDrawing,
} from '@joseph/drawing-core';
import {describe, expect, it} from 'vitest';
import {
  FIRST_PARTY_TOOLS,
  LEGACY_ALIAS_TOOLS,
  REFERENCE_TOOLS,
  REPLACED_REFERENCE_KINDS,
  TERMINAL_TOOLS,
  TOOLBAR_FIRST_PARTY_IDS,
  contractColor,
  referenceView,
} from '.';
import {TRANSFORM, renderOps, texts} from './testing/harness';

/**
 * Builds a stored reference document as the bridge wrote it.
 * @param toolId Reference tool id.
 * @param anchors Anchors.
 * @param referenceStyle Upstream style saved in props.
 * @param text Text, or null.
 * @return Document.
 */
function stored(
  toolId: string,
  anchors: DrawingDocument['anchors'],
  referenceStyle: Record<string, unknown>,
  text: string | null = null
): DrawingDocument {
  return createDrawing({
    toolId,
    toolVersion: 1,
    instrumentId: 'mock:perp:BTCUSD',
    timeframe: null,
    anchors,
    style: {color: '#0097a7', line_width: 2, line_style: 'solid'},
    props: {reference_style: referenceStyle, reference_data: {keep: [1]}},
    text,
    zIndex: 1,
    nowMs: 0,
    newId: () => 'r1',
  });
}

describe('legacy aliases', () => {
  it('cover exactly the replaced reference ids, hidden', () => {
    expect(LEGACY_ALIAS_TOOLS.map(t => t.manifest.id).sort()).toEqual(
      Object.keys(REPLACED_REFERENCE_KINDS).sort()
    );
    expect(LEGACY_ALIAS_TOOLS.every(t => t.manifest.hidden === true)).toBe(
      true
    );
    const firstParty = new Set(FIRST_PARTY_TOOLS.map(t => t.manifest.id));
    for (const id of Object.values(REPLACED_REFERENCE_KINDS)) {
      expect(firstParty.has(id)).toBe(true);
      expect(TOOLBAR_FIRST_PARTY_IDS.has(id)).toBe(true);
    }
  });

  it('register with the rest of the Terminal tools without clashes', () => {
    const registry = new ToolRegistry();
    for (const tool of TERMINAL_TOOLS) {
      registry.register(tool);
    }
    expect(registry.list()).toHaveLength(
      FIRST_PARTY_TOOLS.length + REFERENCE_TOOLS.length + 15
    );
    expect(registry.get('reference.callout')?.manifest.hidden).toBe(true);
    expect(registry.get('reference.trend-line')).toBeDefined();
  });

  it('convert upstream colours to contract colours', () => {
    expect(contractColor('#0097a7', 50)).toBe('#0097a780');
    expect(contractColor('rgba(41, 98, 255, 0.25)')).toBe('#2962ff40');
    expect(contractColor('#abc')).toBe('#aabbcc');
    expect(contractColor('teal')).toBeUndefined();
  });

  it('read first-party fields first and upstream settings for the rest', () => {
    const doc = stored(
      'reference.callout',
      [
        {time_ms: 600_000, price: '150'},
        {time_ms: 1_800_000, price: '180'},
      ],
      {
        textColor: '#ffffff',
        fontSize: 18,
        bold: true,
        backgroundColor: '#0097a7',
        transparency: 50,
      },
      'Old note'
    );
    const view = referenceView(doc);
    expect(view.style.font_size).toBe(18);
    expect(view.style.fill_color).toBe('#0097a780');
    expect(view.style.text_color).toBe('#ffffff');
    expect((view.props as Record<string, unknown>).bold).toBe(true);
    const edited = {
      ...doc,
      style: {...doc.style, font_size: 12},
      props: {...(doc.props as object), bold: false},
    };
    const next = referenceView(edited);
    expect(next.style.font_size).toBe(12);
    expect((next.props as Record<string, unknown>).bold).toBe(false);
    expect(doc.style.font_size).toBeUndefined();
  });

  it('paint, hit and move stored drawings while keeping reference props', () => {
    const callout = LEGACY_ALIAS_TOOLS.find(
      t => t.manifest.id === 'reference.callout'
    );
    if (!callout) throw new Error('no callout alias');
    const doc = stored(
      'reference.callout',
      [
        {time_ms: 600_000, price: '150'},
        {time_ms: 1_800_000, price: '180'},
      ],
      {fontSize: 14},
      'Old note'
    );
    expect(texts(renderOps(callout, doc))).toEqual(['Old note']);
    expect(callout.hitTest(doc, TRANSFORM, {x: 310, y: 110}, 6)).toEqual({
      part: 'body',
    });
    const store = new DrawingStore();
    store.execute(createCommand(doc));
    store.update(
      doc.drawing_id,
      d => translateDrawing(d, 60_000, '1', 1),
      'Move'
    );
    const moved = store.find(doc.drawing_id);
    expect(moved?.props).toEqual(doc.props);
    expect(moved?.anchors[0]).toEqual({time_ms: 660_000, price: '151'});
  });

  it('keep the variant of Schiff pitchforks and info lines', () => {
    const anchors = [
      {time_ms: 0, price: '150'},
      {time_ms: 600_000, price: '160'},
      {time_ms: 600_000, price: '140'},
    ];
    const schiff = LEGACY_ALIAS_TOOLS.find(
      t => t.manifest.id === 'reference.schiff-pitchfork'
    );
    const moves = schiff
      ? renderOps(schiff, stored('reference.schiff-pitchfork', anchors, {}))
          .filter(o => o.op === 'moveTo')
          .map(o => o.args)
      : [];
    expect(moves).toContainEqual([0, 225]);
    const info = LEGACY_ALIAS_TOOLS.find(
      t => t.manifest.id === 'reference.info-line'
    );
    const line = stored('reference.info-line', anchors.slice(0, 2), {
      showStats: false,
    });
    expect(info ? texts(renderOps(info, line)) : ['missing']).toEqual([]);
    const shown = stored('reference.info-line', anchors.slice(0, 2), {});
    expect(info ? texts(renderOps(info, shown)).length : 0).toBe(3);
  });

  it('read profile rows and the down colour from the upstream settings', () => {
    const view = referenceView(
      stored('reference.fixed-range-volume-profile', [], {
        vp: {rows: 40, downColor: 'rgba(242, 54, 69, 0.7)'},
      })
    );
    expect((view.props as Record<string, unknown>).rows).toBe(40);
    expect(view.style.fill_color).toBe('#f23645b3');
  });
});
