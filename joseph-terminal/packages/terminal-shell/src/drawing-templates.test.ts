/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/** @fileoverview Tests of drawing defaults and templates. */

import {describe, expect, it} from 'vitest';
import {
  DRAWING_TEMPLATES_KEY,
  DrawingTemplateRepository,
  lookOfDrawing,
  sanitizeDrawingStyle,
} from './drawing-templates';

/**
 * Returns an in-memory storage.
 * @return Storage and its map.
 */
function memory() {
  const map = new Map<string, string>();
  return {
    map,
    storage: {
      getItem: (key: string) => map.get(key) ?? null,
      setItem: (key: string, value: string) => void map.set(key, value),
    },
  };
}

const DRAWING = {
  style: {
    color: '#00ff00',
    line_width: 2,
    line_style: 'dashed' as const,
  },
  props: {levels: ['0', '0.5'], reference_data: {glyph: 'x'}},
  text: 'Breakout',
};

describe('drawing templates', () => {
  it('keeps a default per tool until reset', () => {
    const {storage} = memory();
    const repo = new DrawingTemplateRepository(storage);
    expect(repo.defaultFor('trendline')).toBeNull();
    repo.setDefault('trendline', lookOfDrawing(DRAWING, true));
    expect(repo.defaultFor('trendline')).toEqual({
      style: DRAWING.style,
      props: {levels: ['0', '0.5']},
    });
    repo.resetDefault('trendline');
    expect(repo.defaultFor('trendline')).toBeNull();
  });

  it('saves named templates per tool, with or without text', () => {
    const {storage} = memory();
    const repo = new DrawingTemplateRepository(storage);
    let calls = 0;
    repo.subscribe(() => void (calls += 1));
    repo.saveTemplate('text', 'Plain', lookOfDrawing(DRAWING, false), 1);
    repo.saveTemplate('text', 'With text', lookOfDrawing(DRAWING, true), 2);
    repo.saveTemplate('ray', 'Other', lookOfDrawing(DRAWING, false), 3);
    expect(repo.templates('text').map(t => t.name)).toEqual([
      'With text',
      'Plain',
    ]);
    expect(repo.templates('text')[0]?.look.text).toBe('Breakout');
    expect(repo.templates('text')[1]?.look.text).toBeUndefined();
    // Same name replaces.
    repo.saveTemplate('text', 'plain', lookOfDrawing(DRAWING, false), 4);
    expect(repo.templates('text').map(t => t.name)).toEqual([
      'plain',
      'With text',
    ]);
    repo.removeTemplate('text', 'PLAIN');
    expect(repo.templates('text')).toHaveLength(1);
    expect(calls).toBe(5);
    expect(() =>
      repo.saveTemplate('text', '  ', lookOfDrawing(DRAWING, false), 5)
    ).toThrow('name');
  });

  it('exports and imports defaults and templates', () => {
    const source = new DrawingTemplateRepository(memory().storage);
    source.setDefault('ray', lookOfDrawing(DRAWING, false));
    source.saveTemplate('ray', 'Thick', lookOfDrawing(DRAWING, false), 1);
    const text = source.exportJson();
    const {storage, map} = memory();
    const target = new DrawingTemplateRepository(storage);
    expect(target.importJson(text)).toEqual({defaults: 1, templates: 1});
    expect(target.templates('ray')[0]?.name).toBe('Thick');
    expect(target.defaultFor('ray')?.style.line_width).toBe(2);
    expect(map.has(DRAWING_TEMPLATES_KEY)).toBe(true);
    expect(() => target.importJson('[')).toThrow('JSON');
    expect(() => target.importJson('{"schema_version":9}')).toThrow(
      'drawing templates'
    );
  });

  it('drops invalid style fields from untrusted input', () => {
    expect(
      sanitizeDrawingStyle({
        color: 'red',
        line_width: 99,
        line_style: 'solid',
        font_size: 12,
        fill_color: '#11223344',
        extend_left: 'yes',
        extra: 1,
      })
    ).toEqual({line_style: 'solid', font_size: 12, fill_color: '#11223344'});
  });
});
