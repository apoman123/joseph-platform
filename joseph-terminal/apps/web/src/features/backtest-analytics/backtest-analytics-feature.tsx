/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Backtest analytics feature: the metrics panel of a
 * backtest run in the bottom dock — category-grouped metric table with
 * persisted show/hide toggles plus the equity, drawdown, monthly-returns
 * and rolling-Sharpe charts. The data comes through the `AnalyticsSource`
 * seam: the engine source (Phase Q6 wiring) re-computes the newest run's
 * contract bundle over HTTP; demo mode and engine-less setups keep the
 * golden-derived mock fixture.
 */

import {useMemo, type ReactNode} from 'react';
import type {WebFeature, WebSlotProps} from '../../shell/react-bindings';
import {readConfig} from '../../composition/env';
import {
  createEngineAnalyticsSource,
  createMockAnalyticsSource,
  type AnalyticsSource,
} from './data-source';
import {AnalyticsPanel} from './analytics-panel';
import {createVisibilityController} from './visibility';

/**
 * Builds the analytics feature: the bottom-panel metrics panel bound to
 * the feature's persisted visibility settings.
 * @return Feature.
 */
export function backtestAnalyticsFeature(): WebFeature {
  return {
    manifest: {
      id: 'backtest-analytics',
      version: '1.0.0',
      owner: 'terminal-strategy',
      displayName: 'Backtest analytics',
      description:
        'Metric table and equity, drawdown, monthly and rolling-Sharpe charts of a backtest run.',
      uiSlots: ['bottom-panel'],
      requiredCapabilities: ['strategy'],
      permissions: ['strategy:read'],
      settingsSchemaVersion: 1,
      contractVersion: 1,
      removal: {
        notes:
          'View-only over backtest runs; removing it only drops the persisted metric visibility preferences.',
      },
    },
    activate(ctx) {
      /**
       * Renders the analytics panel bound to the feature's settings store
       * and to the engine's real analytics when one is configured.
       * @param props Slot props.
       * @return Element.
       */
      function AnalyticsSlot(props: WebSlotProps): ReactNode {
        const controller = useMemo(
          () => createVisibilityController(props.ctx.settings),
          [props.ctx.settings]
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
      ctx.slots.contribute('bottom-panel', {
        id: 'backtest-analytics',
        title: 'Backtest analytics',
        order: 55,
        icon: 'chart',
        view: AnalyticsSlot,
      });
      return () => undefined;
    },
  };
}
