/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Show/hide state for the backtest analytics panel: the
 * default profile (which metrics start visible), per-metric and
 * per-category toggles, and persistence through the terminal's convention
 * — the versioned `FeatureSettingsStore` the registry hands every feature
 * (key `joseph.settings.backtest-analytics`), so selections survive a
 * reload and tests can swap in `MemoryStorage`.
 */

import {
  createStore,
  type Disposer,
  type FeatureSettingsStore,
  type WritableStore,
} from '@joseph/feature-registry';

/** The feature id whose settings namespace holds the visibility state. */
export const VISIBILITY_FEATURE_ID = 'backtest-analytics';

/** Schema version of the persisted visibility settings. */
export const VISIBILITY_SETTINGS_VERSION = 1;

/**
 * Metrics the default profile shows: the high-value subset of the
 * contract's metric keys. Everything else starts hidden but stays one
 * click away in the restore strip.
 */
export const DEFAULT_VISIBLE_METRICS: ReadonlySet<string> = new Set([
  'alpha',
  'avg_return',
  'best',
  'beta',
  'cagr',
  'calmar',
  'comp',
  'consecutive_wins',
  'exposure',
  'expected_shortfall',
  'information_ratio',
  'kelly_criterion',
  'max_drawdown',
  'profit_factor',
  'r_squared',
  'recovery_factor',
  'sharpe',
  'skew',
  'sortino',
  'tail_ratio',
  'value_at_risk',
  'volatility',
  'win_rate',
  'worst',
]);

/** User overrides on top of the default profile, as persisted. */
export interface VisibilitySettings {
  /** Metric key → whether the user forced it visible (true) or hidden (false). */
  metricOverrides: Readonly<Record<string, boolean>>;
  /** Category key → whether the user forced the group visible or hidden. */
  categoryOverrides: Readonly<Record<string, boolean>>;
}

/** An empty settings value: the default profile, no overrides. */
export const DEFAULT_VISIBILITY: VisibilitySettings = {
  metricOverrides: {},
  categoryOverrides: {},
};

/** The controller the panel drives: observable state plus toggle actions. */
export interface VisibilityController {
  /** Observable settings; components subscribe through `useStore`. */
  readonly store: WritableStore<VisibilitySettings>;
  /**
   * Returns whether one metric passes its own visibility (the default
   * profile or the user override). Category gating is the table's job.
   * @param metricKey The contract metric key.
   * @return True when the metric itself is visible.
   */
  isMetricVisible(metricKey: string): boolean;
  /**
   * Returns whether one category group is shown (categories default to
   * visible; hiding a group hides all of its metrics).
   * @param categoryKey The contract category key.
   * @return True when the group is visible.
   */
  isCategoryVisible(categoryKey: string): boolean;
  /**
   * Flips one metric between visible and hidden, persisting the override.
   * @param metricKey The contract metric key.
   */
  toggleMetric(metricKey: string): void;
  /**
   * Flips one category group between visible and hidden, persisting the
   * override.
   * @param categoryKey The contract category key.
   */
  toggleCategory(categoryKey: string): void;
  /** Clears every override, returning the panel to the default profile. */
  reset(): void;
  /**
   * Subscribes to settings changes.
   * @param listener Called after every mutation.
   * @return The disposer.
   */
  subscribe(listener: (settings: VisibilitySettings) => void): Disposer;
}

/**
 * Returns a copy of the settings with every non-boolean entry dropped, so
 * corrupted or hand-edited storage degrades to the defaults instead of
 * crashing the panel.
 * @param value The value read from storage.
 * @return Sanitized settings.
 */
function sanitize(value: unknown): VisibilitySettings {
  if (typeof value !== 'object' || value === null) {
    return {...DEFAULT_VISIBILITY};
  }
  const record = value as Record<string, unknown>;
  return {
    metricOverrides: booleanMap(record.metricOverrides),
    categoryOverrides: booleanMap(record.categoryOverrides),
  };
}

/**
 * Keeps only the boolean entries of a stored map.
 * @param value The stored map, of any shape.
 * @return A fresh record of booleans.
 */
function booleanMap(value: unknown): Record<string, boolean> {
  if (typeof value !== 'object' || value === null) return {};
  const result: Record<string, boolean> = {};
  for (const [key, entry] of Object.entries(value as Record<string, unknown>)) {
    if (typeof entry === 'boolean') result[key] = entry;
  }
  return result;
}

/**
 * Creates the visibility controller of one panel instance: reads the
 * persisted settings (falling back to the default profile), exposes the
 * toggles and writes every change back through the settings store.
 * @param settings The feature's persisted settings store (the registry
 *     builds it from the manifest id and schema version).
 * @return The controller.
 */
export function createVisibilityController(
  settings: FeatureSettingsStore
): VisibilityController {
  const store = createStore<VisibilitySettings>(
    sanitize(settings.read<unknown>(null))
  );
  const persist = (): void => {
    settings.write(store.get());
  };
  const isMetricVisible = (metricKey: string): boolean =>
    store.get().metricOverrides[metricKey] ??
    DEFAULT_VISIBLE_METRICS.has(metricKey);
  const isCategoryVisible = (categoryKey: string): boolean =>
    store.get().categoryOverrides[categoryKey] ?? true;
  return {
    store,
    isMetricVisible,
    isCategoryVisible,
    toggleMetric(metricKey) {
      const next = !isMetricVisible(metricKey);
      store.set({
        ...store.get(),
        metricOverrides: {...store.get().metricOverrides, [metricKey]: next},
      });
      persist();
    },
    toggleCategory(categoryKey) {
      const next = !isCategoryVisible(categoryKey);
      store.set({
        ...store.get(),
        categoryOverrides: {
          ...store.get().categoryOverrides,
          [categoryKey]: next,
        },
      });
      persist();
    },
    reset() {
      store.set({...DEFAULT_VISIBILITY});
      persist();
    },
    subscribe(listener) {
      return store.subscribe(value => {
        listener(value);
      });
    },
  };
}
