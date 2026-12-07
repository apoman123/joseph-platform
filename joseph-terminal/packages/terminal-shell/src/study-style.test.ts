/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Study styles (workspace schema v3): the v2 → v3 migration
 * of saved workspaces and templates, interval visibility, and the rewrite
 * of studies of retired catalog ids (`CatalogList.aliases`).
 */

import type {CatalogAlias} from '@joseph/contracts';
import {describe, expect, it} from 'vitest';
import {WorkspaceRepository, parseWorkspace} from './persistence';
import {applyStudyAlias} from './study-aliases';
import {
  allIntervals,
  defaultStudyStyle,
  intervalOf,
  migrateWorkspaceV2,
  shownOnInterval,
} from './study-style';
import {TEMPLATE_STORAGE_KEY, TemplateRepository} from './templates';
import {createDefaultWorkspace, type StudyState} from './workspace';

/** A current (v3) workspace. */
const BASE = createDefaultWorkspace({
  workspaceId: 'ws',
  instrumentId: 'mock:perp:BTCUSD',
  timeframe: '5m',
  nowMs: 1,
});

/**
 * Returns the v2 form of a v3 workspace: no study styles.
 * @param inputs Inputs of its EMA study.
 * @return Plain JSON v2 document.
 */
function v2Document(inputs: Record<string, unknown>): unknown {
  const doc = JSON.parse(JSON.stringify(BASE)) as {
    schema_version: number;
    charts: Array<{studies: Array<Record<string, unknown>>}>;
  };
  doc.schema_version = 2;
  for (const chart of doc.charts) {
    for (const study of chart.studies) {
      delete study.style;
      if (study.script_id === 'builtin:ema') study.inputs = inputs;
    }
  }
  return doc;
}

/**
 * Builds a study for alias tests.
 * @param fields Fields that differ from a plain built-in study.
 * @return The study.
 */
function study(fields: Partial<StudyState>): StudyState {
  return {
    study_id: 'builtin:sma',
    script_id: 'builtin:sma',
    version: 0,
    kind: 'indicator',
    name: 'SMA',
    visible: true,
    inputs: {},
    colors: {},
    style: defaultStudyStyle(),
    ...fields,
  };
}

/**
 * Builds an alias with empty tables.
 * @param fields Fields that differ.
 * @return The alias.
 */
function alias(fields: Partial<CatalogAlias>): CatalogAlias {
  return {
    script_id: 'builtin:sma',
    inputs: {},
    values: {},
    colors: {},
    levels: {},
    plots: {},
    dropped: [],
    ...fields,
  };
}

describe('workspace schema v3', () => {
  it('migrates v2 documents: styles filled, retired defaults pinned', () => {
    const parsed = parseWorkspace(JSON.stringify(v2Document({})), 5);
    expect(parsed.ok).toBe(true);
    if (!parsed.ok) return;
    expect(parsed.workspace.schema_version).toBe(3);
    expect(parsed.migrated).toBe(false);
    const studies = parsed.workspace.charts[0]?.studies ?? [];
    for (const item of studies) {
      expect(item.style).toEqual(defaultStudyStyle());
    }
    expect(studies.find(s => s.script_id === 'builtin:ema')?.inputs).toEqual({
      length: 20,
    });
    expect(
      studies.find(s => s.script_id === 'builtin:volume_delta')?.inputs
    ).toEqual({});
  });

  it('keeps an explicit length and leaves v3 studies alone', () => {
    const migrated = migrateWorkspaceV2(v2Document({length: 50})) as {
      charts: Array<{studies: StudyState[]}>;
    };
    expect(
      migrated.charts[0]?.studies.find(s => s.script_id === 'builtin:ema')
        ?.inputs
    ).toEqual({length: 50});
    // A v3 EMA without a length is the engine default (OpenTern's 9).
    const again = migrateWorkspaceV2({...BASE, schema_version: 2}) as {
      charts: Array<{studies: StudyState[]}>;
    };
    expect(again.charts[0]?.studies[0]?.inputs).toEqual({});
  });

  it('loads stored v2 workspaces and rejects unknown versions', () => {
    const memory = new Map<string, string>([
      ['joseph.workspace.v1.ws', JSON.stringify(v2Document({}))],
    ]);
    const repo = new WorkspaceRepository({
      getItem: key => memory.get(key) ?? null,
      setItem: (key, value) => void memory.set(key, value),
    });
    expect(repo.load('ws', 1)?.schema_version).toBe(3);
    const future = parseWorkspace(
      JSON.stringify({...BASE, schema_version: 4}),
      1
    );
    expect(future.ok).toBe(false);
  });

  it('completes the studies of templates saved before v3', () => {
    const memory = new Map<string, string>();
    const storage = {
      getItem: (key: string) => memory.get(key) ?? null,
      setItem: (key: string, value: string) => void memory.set(key, value),
    };
    const studies = [{...study({}), style: undefined}];
    memory.set(
      TEMPLATE_STORAGE_KEY,
      JSON.stringify([
        {
          schema_version: 2,
          template_id: 't',
          name: 'Old',
          created_at_ms: 1,
          presentation: {
            chart_type: 'candles',
            price_scale: 'linear',
            show_volume: true,
            studies,
          },
        },
      ])
    );
    const [template] = new TemplateRepository(storage).list();
    expect(template?.presentation.studies[0]?.style).toEqual(
      defaultStudyStyle()
    );
    expect(template?.presentation.studies[0]?.inputs).toEqual({length: 20});
  });
});

describe('interval visibility', () => {
  it('splits timeframes into unit and count', () => {
    expect(intervalOf('15s')).toEqual({unit: 'seconds', count: 15});
    expect(intervalOf('45m')).toEqual({unit: 'minutes', count: 45});
    expect(intervalOf('12h')).toEqual({unit: 'hours', count: 12});
    expect(intervalOf('1d')).toEqual({unit: 'days', count: 1});
    expect(intervalOf('1w')).toEqual({unit: 'weeks', count: 1});
    expect(intervalOf('1M')).toEqual({unit: 'months', count: 1});
  });

  it('shows on every interval unless restricted', () => {
    expect(shownOnInterval(defaultStudyStyle(), '1m')).toBe(true);
    const intervals = allIntervals();
    intervals.minutes = {enabled: true, from: 5, to: 30};
    intervals.days = {enabled: false, from: 1, to: 366};
    const style = {intervals};
    expect(shownOnInterval(style, '1m')).toBe(false);
    expect(shownOnInterval(style, '5m')).toBe(true);
    expect(shownOnInterval(style, '45m')).toBe(false);
    expect(shownOnInterval(style, '1d')).toBe(false);
    expect(shownOnInterval(style, '4h')).toBe(true);
  });
});

describe('catalog aliases', () => {
  it('moves retired colour inputs to plot colours and renames plots', () => {
    const rewritten = applyStudyAlias(
      study({inputs: {length: 20, color: '#112233'}, colors: {SMA: '#445566'}}),
      alias({colors: {color: 'MA'}, plots: {SMA: 'MA'}}),
      {length: {}, source: {}, offset: {}}
    );
    expect(rewritten?.inputs).toEqual({length: 20});
    // The saved plot colour wins, as it did when painted.
    expect(rewritten?.colors).toEqual({MA: '#445566'});
    const plain = applyStudyAlias(
      study({inputs: {color: '#112233'}}),
      alias({colors: {color: 'MA'}}),
      {}
    );
    expect(plain?.colors).toEqual({MA: '#112233'});
  });

  it('moves retired levels and is idempotent for same-id aliases', () => {
    const rsi = alias({
      script_id: 'builtin:rsi',
      colors: {color: 'RSI'},
      levels: {upper: 'Upper Band', lower: 'Lower Band'},
    });
    const rewritten = applyStudyAlias(
      study({script_id: 'builtin:rsi', inputs: {length: 10, upper: 80}}),
      rsi,
      {length: {}, source: {}, ma: {}, ma_length: {}}
    );
    expect(rewritten?.inputs).toEqual({length: 10});
    expect(rewritten?.style.levels).toEqual({'Upper Band': {value: 80}});
    if (!rewritten) return;
    expect(applyStudyAlias(rewritten, rsi, {length: {}})).toBeNull();
  });

  it('renames inputs, maps their values and drops style inputs', () => {
    const pivots = alias({
      script_id: 'builtin:pivots_std',
      inputs: {period: 'tf', pivots_back: 'back'},
      values: {period: {'1w': 'Weekly'}},
      dropped: ['pivot_color'],
    });
    const rewritten = applyStudyAlias(
      study({
        study_id: 'builtin:pivot_points',
        script_id: 'builtin:pivot_points',
        inputs: {period: '1w', pivots_back: 5, pivot_color: '#ffffff', x: 1},
      }),
      pivots,
      {tf: {}, back: {}}
    );
    expect(rewritten).toMatchObject({
      study_id: 'builtin:pivot_points',
      script_id: 'builtin:pivots_std',
      inputs: {tf: 'Weekly', back: 5, x: 1},
    });
    if (!rewritten) return;
    expect(applyStudyAlias(rewritten, pivots, {tf: {}, back: {}})).toBeNull();
  });

  it('moves retired opt-in ids without touching inputs', () => {
    const rewritten = applyStudyAlias(
      study({script_id: 'builtin:rust-ema', inputs: {length: 3}}),
      alias({script_id: 'builtin:ema'}),
      {length: {}}
    );
    expect(rewritten).toMatchObject({
      script_id: 'builtin:ema',
      inputs: {length: 3},
    });
  });
});
