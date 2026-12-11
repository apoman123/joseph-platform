/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Tests of drawing schema 2: interval visibility, quick picks
 * and the 1 → 2 migration (mirrored by `crates/drawing-core`).
 */

import type {DrawingDocument} from '@joseph/contracts';
import {describe, expect, it} from 'vitest';
import {appliesToTimeframe, DRAWING_SCHEMA_VERSION} from './document';
import {
  describeIntervals,
  everyInterval,
  fromTimeframeUp,
  isDrawingIntervals,
  onlyTimeframe,
  showsEveryInterval,
  shownOnTimeframe,
} from './intervals';
import {MigrationRegistry} from './migrations';
import {isImportableDrawing} from './persistence';

/**
 * Returns a schema-1 trend line as stored before interval visibility.
 * @param extra Fields to override.
 * @return Raw document.
 */
function v1(extra: Record<string, unknown> = {}): Record<string, unknown> {
  return {
    schema_version: 1,
    drawing_id: 'a',
    tool_id: 'trendline',
    tool_version: 1,
    instrument_id: 'mock:perp:BTCUSD',
    timeframe: null,
    anchors: [
      {time_ms: 1, price: '1'},
      {time_ms: 2, price: '2'},
    ],
    style: {color: '#e66fd2', line_width: 1, line_style: 'solid'},
    text: null,
    props: {keep: 1.5},
    locked: false,
    visible: true,
    z_index: 0,
    created_at_ms: 1,
    updated_at_ms: 1,
    ...extra,
  };
}

describe('interval visibility', () => {
  it('shows everything without a restriction', () => {
    expect(shownOnTimeframe(null, '1m')).toBe(true);
    expect(shownOnTimeframe(undefined, '1M')).toBe(true);
    expect(showsEveryInterval(everyInterval())).toBe(true);
    expect(shownOnTimeframe(everyInterval(), '45m')).toBe(true);
  });

  it('picks only one timeframe', () => {
    const only = onlyTimeframe('4h');
    expect(only.hours).toEqual({enabled: true, from: 4, to: 4});
    expect(only.minutes.enabled).toBe(false);
    expect(shownOnTimeframe(only, '4h')).toBe(true);
    expect(shownOnTimeframe(only, '1h')).toBe(false);
    expect(shownOnTimeframe(only, '1d')).toBe(false);
    expect(describeIntervals(only)).toBe('4h');
  });

  it('picks a timeframe and above', () => {
    const above = fromTimeframeUp('4h');
    expect(shownOnTimeframe(above, '1h')).toBe(false);
    expect(shownOnTimeframe(above, '15m')).toBe(false);
    expect(shownOnTimeframe(above, '4h')).toBe(true);
    expect(shownOnTimeframe(above, '12h')).toBe(true);
    expect(shownOnTimeframe(above, '1d')).toBe(true);
    expect(shownOnTimeframe(above, '1M')).toBe(true);
    expect(describeIntervals(above)).toBe('4h–24h, 1D–366D, 1W–52W, 1M–12M');
  });

  it('keeps range edges inclusive per unit', () => {
    const ranges = {
      ...everyInterval(),
      minutes: {enabled: true, from: 5, to: 15},
      seconds: {enabled: false, from: 1, to: 59},
    };
    expect(shownOnTimeframe(ranges, '5m')).toBe(true);
    expect(shownOnTimeframe(ranges, '15m')).toBe(true);
    expect(shownOnTimeframe(ranges, '3m')).toBe(false);
    expect(shownOnTimeframe(ranges, '30m')).toBe(false);
    expect(shownOnTimeframe(ranges, '30s')).toBe(false);
    expect(showsEveryInterval(ranges)).toBe(false);
  });

  it('validates untrusted visibility', () => {
    expect(isDrawingIntervals(everyInterval())).toBe(true);
    expect(isDrawingIntervals({...everyInterval(), extra: 1})).toBe(false);
    expect(
      isDrawingIntervals({
        ...everyInterval(),
        days: {enabled: true, from: 0, to: 2},
      })
    ).toBe(false);
    expect(isDrawingIntervals([])).toBe(false);
  });

  it('hides off-interval drawings from the timeframe filter', () => {
    const doc = {
      ...v1(),
      schema_version: 2,
      intervals: onlyTimeframe('1h'),
    } as unknown as DrawingDocument;
    expect(appliesToTimeframe(doc, '1h')).toBe(true);
    expect(appliesToTimeframe(doc, '5m')).toBe(false);
  });
});

describe('schema 1 to 2 migration', () => {
  const registry = new MigrationRegistry();

  it('upgrades the version and keeps every other field', () => {
    const outcome = registry.read(v1());
    expect(outcome.kind).toBe('document');
    if (outcome.kind !== 'document') return;
    expect(outcome.migrated).toBe(true);
    expect(outcome.doc.schema_version).toBe(DRAWING_SCHEMA_VERSION);
    expect(outcome.doc.intervals).toBeUndefined();
    expect(outcome.doc.props).toEqual({keep: 1.5});
  });

  it('turns a single-timeframe scope into interval visibility', () => {
    const outcome = registry.read(v1({timeframe: '15m'}));
    if (outcome.kind !== 'document') throw new Error('not migrated');
    expect(outcome.doc.timeframe).toBeNull();
    expect(outcome.doc.intervals).toEqual(onlyTimeframe('15m'));
    expect(appliesToTimeframe(outcome.doc, '15m')).toBe(true);
    expect(appliesToTimeframe(outcome.doc, '5m')).toBe(false);
    expect(isImportableDrawing(outcome.doc, 'mock:perp:BTCUSD')).toBe(true);
  });

  it('chains schema 0 through 1 to 2', () => {
    const outcome = registry.read({
      id: 'old',
      tool: 'horizontal-line',
      instrument: 'mock:perp:BTCUSD',
      points: [{t: 5, p: 1}],
    });
    if (outcome.kind !== 'document') throw new Error('not migrated');
    expect(outcome.doc.schema_version).toBe(2);
  });

  it('keeps schema 3 opaque', () => {
    const future = {schema_version: 3, drawing_id: 'f'};
    expect(registry.read(future).kind).toBe('opaque');
  });

  it('refuses malformed visibility on import', () => {
    const outcome = registry.read(
      v1({schema_version: 2, intervals: {days: true}})
    );
    if (outcome.kind !== 'document') throw new Error('not read');
    expect(isImportableDrawing(outcome.doc, 'mock:perp:BTCUSD')).toBe(false);
  });
});
