/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Resolving migrated plugin layers and retired catalog ids
 * through the catalog, and the indicator dialog's sections and search.
 */

import type {CatalogScript} from '@joseph/contracts';
import {createChartState} from '@joseph/terminal-shell';
import {describe, expect, it} from 'vitest';
import {
  aliasedStudy,
  catalogLanguage,
  catalogStudy,
  groupByCategory,
  isLegacyPlaceholder,
  languageLabel,
  legacyPluginEntry,
  matchesStudySearch,
  ownedLanguage,
  scriptLanguages,
} from './study-catalog';

/**
 * Builds a minimal catalog entry.
 * @param scriptId Catalog id.
 * @param origin Built-in or plugin.
 * @return Catalog script.
 */
function entry(scriptId: string, origin: 'builtin' | 'plugin'): CatalogScript {
  const script: CatalogScript = {
    script_id: scriptId,
    kind: 'indicator',
    origin,
    package: null,
    package_version: null,
    title: scriptId,
    short_title: scriptId,
    description: '',
    category: '',
    overlay: true,
    inputs: {},
    requests: {},
    source_available: origin === 'builtin',
    source_hash: 'h',
    enabled: true,
  };
  return script;
}

describe('legacy plugin layers', () => {
  const catalog = [
    entry('builtin:zones', 'builtin'),
    entry('plugin:pkg:zones', 'plugin'),
    entry('plugin:a:flow', 'plugin'),
    entry('plugin:b:flow', 'plugin'),
  ];

  it('resolves the single plugin script with the old id', () => {
    expect(
      legacyPluginEntry(catalog, {script_id: 'plugin:*:zones'})?.script_id
    ).toBe('plugin:pkg:zones');
  });

  it('stays unresolved when none or several plugins match', () => {
    expect(legacyPluginEntry(catalog, {script_id: 'plugin:*:flow'})).toBe(
      undefined
    );
    expect(legacyPluginEntry(catalog, {script_id: 'plugin:*:none'})).toBe(
      undefined
    );
    expect(legacyPluginEntry(null, {script_id: 'plugin:*:zones'})).toBe(
      undefined
    );
  });

  it('ignores studies that are not placeholders', () => {
    expect(isLegacyPlaceholder({script_id: 'plugin:pkg:zones'})).toBe(false);
    expect(isLegacyPlaceholder({script_id: 'plugin:*:zones'})).toBe(true);
    expect(legacyPluginEntry(catalog, {script_id: 'builtin:zones'})).toBe(
      undefined
    );
  });
});

describe('catalog aliases and sections', () => {
  it('rewrites a study of a retired id and names it after its target', () => {
    const bb = {
      ...entry('builtin:bb', 'builtin'),
      short_title: 'BB',
      inputs: {
        length: {
          default: 20,
          title: 'Length',
          minimum: 1,
          maximum: 5000,
          options: null,
          step: 1,
          group: '',
          tooltip: '',
        },
      },
    };
    const study = {
      ...catalogStudy(createChartState('c', 'mock:perp:BTCUSD', '5m'), bb),
      study_id: 'builtin:bollinger_bands',
      script_id: 'builtin:bollinger_bands',
      inputs: {length: 30, basis_color: '#ff6d00', fill_color: '#2196f3'},
    };
    const aliases = {
      'builtin:bollinger_bands': {
        script_id: 'builtin:bb',
        inputs: {},
        values: {},
        colors: {basis_color: 'Basis'},
        levels: {},
        plots: {},
        dropped: ['fill_color'],
      },
    };
    const rewritten = aliasedStudy([bb], aliases, study);
    expect(rewritten).toMatchObject({
      study_id: 'builtin:bollinger_bands',
      script_id: 'builtin:bb',
      name: 'BB',
      inputs: {length: 30},
      colors: {Basis: '#ff6d00'},
    });
    // Without the target or the catalog nothing changes.
    expect(aliasedStudy([], aliases, study)).toBeNull();
    expect(aliasedStudy(null, aliases, study)).toBeNull();
    if (rewritten) expect(aliasedStudy([bb], aliases, rewritten)).toBeNull();
  });

  it('orders sections like the indicator dialog and searches every word', () => {
    const scripts = [
      {...entry('builtin:vwap_x', 'builtin'), category: 'Volume'},
      {...entry('builtin:zz', 'builtin'), category: 'Trend'},
      {...entry('builtin:mine', 'builtin'), category: 'Custom'},
      {...entry('builtin:ema', 'builtin'), category: 'Moving averages'},
      {...entry('builtin:nothing', 'builtin'), category: ''},
    ];
    expect(groupByCategory(scripts).map(([name]) => name)).toEqual([
      'Moving averages',
      'Trend',
      'Volume',
      'Custom',
      'Other',
    ]);
    const supertrend = {
      ...entry('builtin:supertrend', 'builtin'),
      title: 'Supertrend',
      short_title: 'ST',
      category: 'Trend',
    };
    expect(matchesStudySearch(supertrend, 'super')).toBe(true);
    expect(matchesStudySearch(supertrend, 'trend ST')).toBe(true);
    expect(matchesStudySearch(supertrend, 'super oscillator')).toBe(false);
    expect(matchesStudySearch(supertrend, '')).toBe(true);
  });
});

describe('script languages', () => {
  it('defaults a missing language to python', () => {
    expect(catalogLanguage(entry('builtin:ema', 'builtin'))).toBe('python');
    expect(
      catalogLanguage({...entry('builtin:ema', 'builtin'), language: 'rust'})
    ).toBe('rust');
    expect(
      catalogLanguage({...entry('builtin:ema', 'builtin'), language: 'pine'})
    ).toBe('pine');
    expect(ownedLanguage({})).toBe('python');
    expect(ownedLanguage({language: 'pine'})).toBe('pine');
  });

  it('labels languages for badges and options', () => {
    expect(languageLabel('rust')).toBe('Rust');
    expect(languageLabel('python')).toBe('Python');
    expect(languageLabel('pine')).toBe('Pine');
  });

  it('lists the languages a category offers in the filter order', () => {
    expect(
      scriptLanguages(
        [
          {...entry('builtin:ema', 'builtin'), language: 'rust'},
          entry('builtin:bb', 'builtin'),
        ],
        [{language: 'pine'}]
      )
    ).toEqual(['rust', 'python', 'pine']);
    expect(scriptLanguages([], [])).toEqual([]);
    expect(scriptLanguages([entry('builtin:bb', 'builtin')], [])).toEqual([
      'python',
    ]);
    expect(scriptLanguages([], [], ['pine'])).toEqual(['pine']);
    expect(
      scriptLanguages(
        [{...entry('builtin:ema', 'builtin'), language: 'rust'}],
        [],
        ['rust', 'python', 'pine']
      )
    ).toEqual(['rust', 'python', 'pine']);
  });
});
