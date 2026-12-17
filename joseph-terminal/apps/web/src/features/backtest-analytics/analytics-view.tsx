/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Self-contained analytics view: the backtest-run metrics
 * panel with persisted visibility toggles and charts. It creates its own
 * settings store under the `backtest-analytics` feature id, so any host
 * panel (the Strategy Report's Analytics tab) can embed it without a dock
 * slot of its own and without migrating the saved preferences.
 */

import {createSettingsStore} from '@joseph/feature-registry';
import {useMemo, type ReactNode} from 'react';
import {readConfig} from '../../composition/env';
import {useRuntime} from '../../shell/runtime-context';
import {AnalyticsPanel} from './analytics-panel';
import {
  createEngineAnalyticsSource,
  createMockAnalyticsSource,
  type AnalyticsSource,
} from './data-source';
import {
  createVisibilityController,
  VISIBILITY_FEATURE_ID,
  VISIBILITY_SETTINGS_VERSION,
} from './visibility';

/**
 * Renders the analytics panel bound to its own persisted settings store
 * and to the engine's real analytics when one is configured.
 * @return Panel element.
 */
export function BacktestAnalyticsView(): ReactNode {
  const runtime = useRuntime();
  const controller = useMemo(
    () =>
      createVisibilityController(
        createSettingsStore(
          runtime.storage,
          VISIBILITY_FEATURE_ID,
          VISIBILITY_SETTINGS_VERSION
        )
      ),
    [runtime.storage]
  );
  const source = useMemo<AnalyticsSource>(() => {
    const config = readConfig();
    // DEMO mode derives from a missing market API URL; without an
    // engine there is nothing to fetch, so the fixture stands in.
    if (config.marketApiUrl === null) {
      return createMockAnalyticsSource();
    }
    return createEngineAnalyticsSource({
      baseUrl: config.marketApiUrl,
      getToken: () => config.devToken ?? '',
    });
  }, []);
  return <AnalyticsPanel controller={controller} source={source} />;
}
