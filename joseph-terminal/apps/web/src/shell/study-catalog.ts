/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The engine's built-in and plugin indicator scripts
 * (`GET /v1/scripts/catalog?kind=indicator`, or the DEMO catalog), loaded
 * once per runtime and shared by the indicator picker, the study legend and
 * the settings dialog. Also turns catalog scripts and owned versions into
 * chart study entries.
 */

'use client';
import type {
  CatalogAlias,
  CatalogScript,
  ChartState,
  ScriptVersion,
} from '@joseph/contracts';
import {createStore, type ReadableStore} from '@joseph/feature-registry';
import {
  LEGACY_PLUGIN_PREFIX,
  applyStudyAlias,
  defaultStudyStyle,
  nextStudyId,
  type StudyState,
} from '@joseph/terminal-shell';
import type {TerminalRuntime} from '../composition/runtime';
import {useStore} from './react-bindings';
import {useRuntime} from './runtime-context';

/** Retired catalog ids and the aliases that resolve them. */
export type StudyAliases = Readonly<Record<string, CatalogAlias | undefined>>;

/** The indicator catalog as the terminal keeps it. */
interface StudyCatalogList {
  /** Enabled indicator scripts in catalog order. */
  scripts: readonly CatalogScript[];
  /** Retired ids of indicator scripts. */
  aliases: StudyAliases;
}

/** Catalog requests in flight or answered, per runtime. */
const loads = new WeakMap<TerminalRuntime, Promise<StudyCatalogList>>();

/** Catalog stores, per runtime. */
const stores = new WeakMap<
  TerminalRuntime,
  ReadableStore<readonly CatalogScript[] | null>
>();

/** Alias stores, per runtime. */
const aliasStores = new WeakMap<
  TerminalRuntime,
  ReadableStore<StudyAliases | null>
>();

/** Catalog sections in the order of the indicator dialog. */
export const CATEGORY_ORDER: readonly string[] = [
  'Moving averages',
  'Bands and channels',
  'Trend',
  'Oscillators',
  'Volatility',
  'Volume',
];

/** An indicator library item's implementation language. */
export type IndicatorLanguage = 'rust' | 'python' | 'pine';

/** Languages in the library filter's option order. */
export const LANGUAGE_ORDER: readonly IndicatorLanguage[] = [
  'rust',
  'python',
  'pine',
];

/**
 * Returns a catalog script's language; a script without the field runs
 * Python (an engine older than the field).
 * @param script Catalog script.
 * @return Its language.
 */
export function catalogLanguage(
  script: Pick<CatalogScript, 'language'>
): IndicatorLanguage {
  return script.language ?? 'python';
}

/**
 * Returns an owned script version's language; a version without the
 * field is Python.
 * @param script Owned script version.
 * @return Its language.
 */
export function ownedLanguage(
  script: Pick<ScriptVersion, 'language'>
): IndicatorLanguage {
  return script.language ?? 'python';
}

/**
 * Labels a language for a badge or a filter option.
 * @param language Language name.
 * @return Its display label, capitalized.
 */
export function languageLabel(language: IndicatorLanguage): string {
  return language.charAt(0).toUpperCase() + language.slice(1);
}

/**
 * Lists the languages a set of library items offers, in the filter's
 * option order; a language outside `LANGUAGE_ORDER` is left out.
 * @param catalog Catalog scripts of the category.
 * @param owned Owned script versions of the category.
 * @param guaranteed Languages the filter always offers, even where the
 *     category has no items in them yet. Pine scripts are owned tenant
 *     versions that never enter the catalog, so a live catalog-backed
 *     category offers no Pine items until the operator imports one.
 * @return Distinct languages ordered by `LANGUAGE_ORDER`.
 */
export function scriptLanguages(
  catalog: readonly CatalogScript[],
  owned: ReadonlyArray<Pick<ScriptVersion, 'language'>>,
  guaranteed: readonly IndicatorLanguage[] = []
): IndicatorLanguage[] {
  const found = new Set<IndicatorLanguage>([
    ...catalog.map(catalogLanguage),
    ...owned.map(ownedLanguage),
    ...guaranteed,
  ]);
  return LANGUAGE_ORDER.filter(language => found.has(language));
}

/**
 * Loads the indicator catalog and its aliases once per runtime; a failed
 * request is forgotten, so the next call retries.
 * @param runtime Runtime whose study client is asked.
 * @return Enabled indicator scripts in catalog order and their aliases.
 */
function loadCatalogList(runtime: TerminalRuntime): Promise<StudyCatalogList> {
  let promise = loads.get(runtime);
  if (!promise) {
    promise = runtime.clients.studies.catalog('indicator').then(list => ({
      scripts: list.scripts.filter(script => script.enabled),
      aliases: list.aliases ?? {},
    }));
    promise.catch(() => void loads.delete(runtime));
    loads.set(runtime, promise);
  }
  return promise;
}

/**
 * Loads the indicator catalog once per runtime; a failed request is
 * forgotten, so the next call retries.
 * @param runtime Runtime whose study client is asked.
 * @return Enabled indicator scripts in catalog order.
 */
export function loadStudyCatalog(
  runtime: TerminalRuntime
): Promise<readonly CatalogScript[]> {
  return loadCatalogList(runtime).then(list => list.scripts);
}

/**
 * Returns the shared alias store of a runtime; subscribing starts the
 * catalog request while it is missing.
 * @param runtime Runtime whose study client is asked.
 * @return Store of the aliases; null until the engine answers.
 */
export function studyAliases(
  runtime: TerminalRuntime
): ReadableStore<StudyAliases | null> {
  const existing = aliasStores.get(runtime);
  if (existing) return existing;
  const inner = createStore<StudyAliases | null>(null);
  /** Requests the list unless it has arrived. */
  function request(): void {
    if (inner.get() !== null) return;
    loadCatalogList(runtime).then(
      list => void inner.set(list.aliases),
      () => undefined
    );
  }
  const store: ReadableStore<StudyAliases | null> = {
    get: () => inner.get(),
    subscribe(listener) {
      request();
      return inner.subscribe(listener);
    },
  };
  aliasStores.set(runtime, store);
  request();
  return store;
}

/**
 * Rewrites a study of a retired catalog id onto the script that replaced
 * it (see `applyStudyAlias`).
 * @param catalog Loaded catalog, or null.
 * @param aliases Loaded aliases, or null.
 * @param study Chart study.
 * @return The rewritten study named after its new script, or null when the
 *     study needs no rewrite or the catalog has not loaded.
 */
export function aliasedStudy(
  catalog: readonly CatalogScript[] | null,
  aliases: StudyAliases | null,
  study: StudyState
): StudyState | null {
  const alias = aliases?.[study.script_id];
  if (!catalog || !alias || study.version > 0) return null;
  const target = catalog.find(script => script.script_id === alias.script_id);
  if (!target) return null;
  const rewritten = applyStudyAlias(study, alias, target.inputs);
  if (!rewritten) return null;
  return {
    ...rewritten,
    name: (target.short_title || target.title).slice(0, 120),
  };
}

/**
 * Groups catalog scripts by section in the indicator dialog's order:
 * OpenTern's sections first, then the others alphabetically, then
 * scripts without a section.
 * @param scripts Scripts to group.
 * @return Section name and its scripts sorted by title.
 */
export function groupByCategory(
  scripts: readonly CatalogScript[]
): Array<[string, CatalogScript[]]> {
  const groups = new Map<string, CatalogScript[]>();
  for (const script of scripts) {
    const category = script.category || 'Other';
    groups.set(category, [...(groups.get(category) ?? []), script]);
  }
  /**
   * Ranks a section: known sections by dialog order, others after them.
   * @param name Section name.
   * @return Sort rank.
   */
  function rank(name: string): number {
    const index = CATEGORY_ORDER.indexOf(name);
    if (index >= 0) return index;
    return name === 'Other' ? CATEGORY_ORDER.length + 1 : CATEGORY_ORDER.length;
  }
  return [...groups]
    .sort(([a], [b]) => rank(a) - rank(b) || a.localeCompare(b))
    .map(([name, items]) => [
      name,
      [...items].sort((a, b) => a.title.localeCompare(b.title)),
    ]);
}

/**
 * Tells whether a catalog script matches a search: every word must occur
 * in its title, short title, id or category, ignoring case.
 * @param script Catalog script.
 * @param query Search text.
 * @return True for an empty query or a match.
 */
export function matchesStudySearch(
  script: Pick<CatalogScript, 'title' | 'short_title' | 'script_id'> &
    Partial<Pick<CatalogScript, 'category' | 'description'>>,
  query: string
): boolean {
  const words = query.toLowerCase().split(/\s+/).filter(Boolean);
  const haystack = [
    script.title,
    script.short_title,
    script.script_id.replace(/^builtin:/, ''),
    script.category ?? '',
  ]
    .join(' ')
    .toLowerCase();
  return words.every(word => haystack.includes(word));
}

/**
 * Returns the shared catalog store of a runtime; subscribing starts the
 * request while the list is missing.
 * @param runtime Runtime whose study client is asked.
 * @return Store of the scripts; null until the engine answers.
 */
export function studyCatalog(
  runtime: TerminalRuntime
): ReadableStore<readonly CatalogScript[] | null> {
  const existing = stores.get(runtime);
  if (existing) return existing;
  const inner = createStore<readonly CatalogScript[] | null>(null);
  /** Requests the list unless it has arrived. */
  function request(): void {
    if (inner.get() !== null) return;
    loadStudyCatalog(runtime).then(
      scripts => void inner.set(scripts),
      () => undefined
    );
  }
  const store: ReadableStore<readonly CatalogScript[] | null> = {
    get: () => inner.get(),
    subscribe(listener) {
      request();
      return inner.subscribe(listener);
    },
  };
  stores.set(runtime, store);
  request();
  return store;
}

/**
 * Subscribes a component to the indicator catalog of the current runtime.
 * @return Scripts in catalog order; null until the engine answers.
 */
export function useStudyCatalog(): readonly CatalogScript[] | null {
  return useStore(studyCatalog(useRuntime()));
}

/**
 * Finds the catalog entry a study runs.
 * @param catalog Loaded catalog, or null.
 * @param study Chart study.
 * @return The entry; undefined for owned scripts and unknown ids.
 */
export function catalogEntry(
  catalog: readonly CatalogScript[] | null,
  study: Pick<StudyState, 'script_id'>
): CatalogScript | undefined {
  return catalog?.find(script => script.script_id === study.script_id);
}

/**
 * Finds the installed plugin script that a migrated plugin layer
 * (`plugin:*:<old id>`) stands for: the one plugin entry whose `ID` is the
 * old id. Nothing is named here; the catalog decides.
 * @param catalog Loaded catalog, or null.
 * @param study Chart study.
 * @return That entry; undefined for other studies, before the catalog
 *     loads, or when zero or several plugins match.
 */
export function legacyPluginEntry(
  catalog: readonly CatalogScript[] | null,
  study: Pick<StudyState, 'script_id'>
): CatalogScript | undefined {
  if (!catalog || !isLegacyPlaceholder(study)) return undefined;
  const id = study.script_id.slice(LEGACY_PLUGIN_PREFIX.length);
  const found = catalog.filter(
    script => script.origin === 'plugin' && script.script_id.endsWith(`:${id}`)
  );
  return found.length === 1 ? found[0] : undefined;
}

/**
 * Tells whether a study is a migrated plugin layer awaiting catalog lookup.
 * @param study Chart study.
 * @return True for `plugin:*:<old id>` script ids.
 */
export function isLegacyPlaceholder(
  study: Pick<StudyState, 'script_id'>
): boolean {
  return study.script_id.startsWith(LEGACY_PLUGIN_PREFIX);
}

/**
 * Returns the legend name of a study.
 * @param catalog Loaded catalog, or null.
 * @param study Chart study.
 * @return The catalog's short title, else the stored name.
 */
export function studyName(
  catalog: readonly CatalogScript[] | null,
  study: StudyState
): string {
  return catalogEntry(catalog, study)?.short_title || study.name;
}

/**
 * Builds a new study entry for a catalog script.
 * @param chart Chart receiving it.
 * @param script Catalog script.
 * @return Visible study with default inputs and a unique study id.
 */
export function catalogStudy(
  chart: ChartState,
  script: CatalogScript
): StudyState {
  return {
    study_id: nextStudyId(chart, script.script_id),
    script_id: script.script_id,
    version: 0,
    kind: 'indicator',
    name: (script.short_title || script.title).slice(0, 120),
    visible: true,
    inputs: {},
    colors: {},
    style: defaultStudyStyle(),
  };
}

/**
 * Builds the study entry of an owned script version; it replaces an
 * existing study of the same script.
 * @param script Owned indicator, strategy or alert version.
 * @return Visible study pinned to the version with its default inputs.
 */
export function ownedStudy(script: ScriptVersion): StudyState {
  return {
    study_id: script.script_id,
    script_id: script.script_id,
    version: script.version,
    kind:
      script.kind === 'strategy' || script.kind === 'alert'
        ? script.kind
        : 'indicator',
    name: script.name.slice(0, 120),
    visible: true,
    inputs: {...script.defaults},
    colors: {},
    style: defaultStudyStyle(),
  };
}
