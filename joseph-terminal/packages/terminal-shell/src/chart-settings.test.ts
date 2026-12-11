/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Chart settings: resolution, cleaning, patches, per-theme
 * colours, reducer actions, "apply to all charts", the user's defaults and
 * template format v3 (with v1 and v2 templates still loading).
 */

import {isWorkspaceContract as workspaceValid} from '@joseph/contracts';
import {describe, expect, it} from 'vitest';
import {
  CHART_DEFAULTS_STORAGE_KEY,
  ChartDefaultsRepository,
  DEFAULT_CHART_SETTINGS,
  patchChartSettings,
  resolveChartSettings,
  sameChartSettings,
  sanitizeChartSettings,
  themeColors,
} from './chart-settings';
import {
  TEMPLATE_STORAGE_KEY,
  TemplateRepository,
  createTemplate,
  isChartTemplate,
  migrateTemplate,
} from './templates';
import {
  activeChart,
  createDefaultWorkspace,
  workspaceReducer,
} from './workspace';
import {
  activeWorkspace,
  createWorkspaceSet,
  workspaceSetReducer,
  type WorkspaceSetState,
} from './workspace-set';

/**
 * Fails the test (a value the test needs is missing).
 * @throws `Error` always.
 */
function fail(): never {
  throw new Error('missing value');
}

/** In-memory storage. */
class MapStorage {
  private readonly map = new Map<string, string>();

  /**
   * Reads a value.
   * @param key Key.
   * @return Value or null.
   */
  getItem(key: string): string | null {
    return this.map.get(key) ?? null;
  }

  /**
   * Writes a value.
   * @param key Key.
   * @param value Value.
   */
  setItem(key: string, value: string): void {
    this.map.set(key, value);
  }
}

/**
 * Creates a one-chart workspace.
 * @param id Workspace id.
 * @return Workspace.
 */
function workspace(id = 'ws') {
  return createDefaultWorkspace({
    workspaceId: id,
    instrumentId: 'mock:perp:BTCUSD',
    timeframe: '5m',
    nowMs: 1,
  });
}

describe('resolveChartSettings', () => {
  it('gives the factory defaults without settings', () => {
    expect(resolveChartSettings(undefined)).toEqual(DEFAULT_CHART_SETTINGS);
    expect(resolveChartSettings({})).toEqual(DEFAULT_CHART_SETTINGS);
  });

  it('overrides field by field and keeps the other defaults', () => {
    const resolved = resolveChartSettings({
      scales: {invert: true, labels: {high_low: true}},
      symbol: {precision: 3},
    });
    expect(resolved.scales.invert).toBe(true);
    expect(resolved.scales.auto).toBe(true);
    expect(resolved.scales.labels.high_low).toBe(true);
    expect(resolved.scales.labels.symbol_last).toBe(true);
    expect(resolved.symbol.precision).toBe(3);
    expect(resolved.symbol.body_visible).toBe(true);
  });

  it('drops values that break the contract instead of failing', () => {
    const clean = sanitizeChartSettings({
      symbol: {precision: 11, line_width: 2, time_zone: 'Mars/../x'},
      scales: {placement: 'top', invert: 'yes', labels: {nope: true}},
      lines: {crosshair_style: 'dotted', text_size: 30},
      canvas: {background: 'gradient', margin_right: -1},
      colors: {dark: {up: '#12345', down: '#00ff00'}, light: {up: 'red'}},
      trading: {orders: false, tag_style: 'compact', bad: {x: 1}},
      unknown: 1,
    });
    expect(clean).toEqual({
      symbol: {line_width: 2},
      lines: {crosshair_style: 'dotted'},
      canvas: {background: 'gradient'},
      trading: {orders: false, tag_style: 'compact'},
      colors: {dark: {down: '#00ff00'}},
    });
    expect(sanitizeChartSettings('x')).toBeUndefined();
    expect(sanitizeChartSettings({symbol: {}})).toBeUndefined();
  });

  it('accepts exchange, local, UTC and IANA zones', () => {
    for (const zone of ['exchange', 'local', 'UTC', 'Asia/Kolkata']) {
      expect(resolveChartSettings({symbol: {time_zone: zone}}).symbol).toEqual(
        expect.objectContaining({time_zone: zone})
      );
    }
    expect(
      resolveChartSettings({symbol: {time_zone: 'America/Argentina/Salta'}})
        .symbol.time_zone
    ).toBe('America/Argentina/Salta');
  });
});

describe('patchChartSettings', () => {
  it('merges sections and scale labels', () => {
    let settings = patchChartSettings(undefined, {scales: {invert: true}});
    settings = patchChartSettings(settings, {
      scales: {labels: {bid_ask: true}},
    });
    settings = patchChartSettings(settings, {
      scales: {labels: {countdown: false}},
    });
    expect(settings).toEqual({
      scales: {invert: true, labels: {bid_ask: true, countdown: false}},
    });
  });

  it('keeps colours per theme and removes a colour with null', () => {
    let settings = patchChartSettings(undefined, {
      colors: {dark: {up: '#00ff00'}},
    });
    settings = patchChartSettings(settings, {
      colors: {light: {up: '#008800', background: '#ffffff'}},
    });
    expect(themeColors(settings, 'dark')).toEqual({up: '#00ff00'});
    expect(themeColors(settings, 'light')).toEqual({
      up: '#008800',
      background: '#ffffff',
    });
    settings = patchChartSettings(settings, {colors: {light: {up: null}}});
    expect(themeColors(settings, 'light')).toEqual({background: '#ffffff'});
    // Switching back to dark restores the dark colours.
    expect(themeColors(settings, 'dark')).toEqual({up: '#00ff00'});
  });

  it('compares settings by their resolved values', () => {
    expect(sameChartSettings(undefined, {scales: {auto: true}})).toBe(true);
    expect(sameChartSettings(undefined, {scales: {auto: false}})).toBe(false);
    expect(
      sameChartSettings({colors: {dark: {up: '#000000'}}}, undefined)
    ).toBe(false);
  });
});

describe('chart settings actions', () => {
  it('patches, replaces and resets one chart, keeping the contract valid', () => {
    let doc = workspace();
    doc = workspaceReducer(
      doc,
      {
        type: 'patchChartSettings',
        chartId: 'chart-1',
        patch: {
          scales: {invert: true, placement: 'left'},
          status_line: {volume: false},
          colors: {dark: {background: '#101010'}},
        },
      },
      2
    );
    expect(activeChart(doc).settings).toEqual({
      scales: {invert: true, placement: 'left'},
      status_line: {volume: false},
      colors: {dark: {background: '#101010'}},
    });
    expect(workspaceValid(doc)).toBe(true);
    doc = workspaceReducer(
      doc,
      {type: 'setPriceScale', chartId: 'chart-1', priceScale: 'indexed'},
      3
    );
    expect(workspaceValid(doc)).toBe(true);
    doc = workspaceReducer(
      doc,
      {type: 'setChartSettings', chartId: 'chart-1', settings: null},
      4
    );
    expect('settings' in activeChart(doc)).toBe(false);
  });

  it('gives new charts the settings passed with addChart', () => {
    const doc = workspaceReducer(
      workspace(),
      {
        type: 'addChart',
        chartId: 'chart-2',
        settings: {lines: {grid_vert: false}},
      },
      2
    );
    expect(activeChart(doc).settings).toEqual({lines: {grid_vert: false}});
  });

  it('applies settings to every chart of every workspace', () => {
    const first = workspaceReducer(
      workspace('a'),
      {type: 'setLayout', layout: '2h'},
      2
    );
    let state: WorkspaceSetState = {
      set: createWorkspaceSet(first, 1),
      closed: [],
    };
    state = workspaceSetReducer(
      state,
      {type: 'new', workspaceId: 'b', instrumentId: 'mock:perp:ETHUSD'},
      3
    );
    state = workspaceSetReducer(
      state,
      {
        type: 'applyChartSettings',
        settings: {symbol: {time_zone: 'Asia/Kolkata'}},
      },
      4
    );
    const charts = state.set.workspaces.flatMap(doc => doc.charts);
    expect(charts).toHaveLength(3);
    for (const chart of charts) {
      expect(chart.settings?.symbol?.time_zone).toBe('Asia/Kolkata');
    }
    expect(activeWorkspace(state.set).updated_at_ms).toBe(4);
  });
});

describe('study order', () => {
  it('moves a study up and down the legend, stopping at the ends', () => {
    let doc = workspace();
    const order = () => activeChart(doc).studies.map(study => study.study_id);
    const first = order();
    doc = workspaceReducer(
      doc,
      {
        type: 'moveStudy',
        chartId: 'chart-1',
        studyId: first[0] ?? '',
        offset: 1,
      },
      2
    );
    expect(order()).toEqual([first[1], first[0], first[2]]);
    const before = doc;
    doc = workspaceReducer(
      doc,
      {
        type: 'moveStudy',
        chartId: 'chart-1',
        studyId: first[1] ?? '',
        offset: -1,
      },
      3
    );
    expect(order()).toEqual([first[1], first[0], first[2]]);
    expect(doc.charts[0]).toBe(before.charts[0]);
  });
});

describe('user defaults', () => {
  it('saves, loads and clears the defaults of new charts', () => {
    const storage = new MapStorage();
    const repo = new ChartDefaultsRepository(storage);
    expect(repo.load()).toBeUndefined();
    const stored: Record<string, unknown> = {
      scales: {labels: {high_low: true}},
      bogus: 1,
    };
    repo.save(stored);
    expect(repo.load()).toEqual({scales: {labels: {high_low: true}}});
    repo.save(undefined);
    expect(repo.load()).toBeUndefined();
    storage.setItem(CHART_DEFAULTS_STORAGE_KEY, '{oops');
    expect(repo.load()).toBeUndefined();
  });
});

describe('template format v3', () => {
  it('captures and applies chart settings', () => {
    let doc = workspaceReducer(
      workspace(),
      {
        type: 'patchChartSettings',
        chartId: 'chart-1',
        patch: {canvas: {background: 'gradient'}},
      },
      2
    );
    const template = createTemplate(activeChart(doc), 'Grad', 't', 3);
    expect(template.schema_version).toBe(3);
    expect(template.presentation.settings).toEqual({
      canvas: {background: 'gradient'},
    });
    doc = workspaceReducer(
      doc,
      {type: 'setChartSettings', chartId: 'chart-1', settings: null},
      4
    );
    doc = workspaceReducer(
      doc,
      {
        type: 'applyChartPresentation',
        chartId: 'chart-1',
        presentation: template.presentation,
      },
      5
    );
    expect(activeChart(doc).settings).toEqual({
      canvas: {background: 'gradient'},
    });
    // A template of a chart at its defaults returns charts to theirs.
    const plain = createTemplate(activeChart(workspace()), 'Plain', 'p', 6);
    doc = workspaceReducer(
      doc,
      {
        type: 'applyChartPresentation',
        chartId: 'chart-1',
        presentation: plain.presentation,
      },
      7
    );
    expect('settings' in activeChart(doc)).toBe(false);
  });

  it('loads v1 and v2 templates, which keep the chart settings', () => {
    const storage = new MapStorage();
    storage.setItem(
      TEMPLATE_STORAGE_KEY,
      JSON.stringify([
        {
          schema_version: 1,
          template_id: 'v1',
          name: 'One',
          created_at_ms: 1,
          presentation: {
            chart_type: 'bars',
            price_scale: 'log',
            show_volume: false,
            indicator_layers: [{plugin_id: 'rsi', visible: true}],
          },
        },
        {
          schema_version: 2,
          template_id: 'v2',
          name: 'Two',
          created_at_ms: 2,
          presentation: {
            chart_type: 'line',
            price_scale: 'percent',
            show_volume: true,
            studies: [],
          },
        },
        {
          schema_version: 3,
          template_id: 'v3',
          name: 'Three',
          created_at_ms: 3,
          presentation: {
            chart_type: 'candles',
            price_scale: 'indexed',
            show_volume: true,
            studies: [],
            settings: {scales: {invert: true, placement: 'middle'}},
          },
        },
      ])
    );
    const templates = new TemplateRepository(storage).list();
    expect(templates.map(t => [t.template_id, t.schema_version])).toEqual([
      ['v3', 3],
      ['v2', 3],
      ['v1', 3],
    ]);
    expect(templates[0]?.presentation.settings).toEqual({
      scales: {invert: true},
    });
    expect('settings' in (templates[1]?.presentation ?? {})).toBe(false);
    expect('settings' in (templates[2]?.presentation ?? {})).toBe(false);
    let doc = workspaceReducer(
      workspace(),
      {
        type: 'patchChartSettings',
        chartId: 'chart-1',
        patch: {lines: {watermark: true}},
      },
      2
    );
    doc = workspaceReducer(
      doc,
      {
        type: 'applyChartPresentation',
        chartId: 'chart-1',
        presentation: templates[2]?.presentation ?? fail(),
      },
      3
    );
    expect(activeChart(doc).chart_type).toBe('bars');
    expect(activeChart(doc).settings).toEqual({lines: {watermark: true}});
  });

  it('leaves unknown versions alone and validates v3 only', () => {
    expect(migrateTemplate({schema_version: 9})).toEqual({schema_version: 9});
    expect(isChartTemplate(migrateTemplate({schema_version: 9}))).toBe(false);
  });
});
