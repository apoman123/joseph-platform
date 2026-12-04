/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/** @fileoverview Persisted market overview state and its terminal command. */

import type {WorkspaceDocument} from '@joseph/contracts';
import type {FeatureStatus} from '@joseph/feature-registry';
import type {TerminalRuntime} from '../../composition/runtime';
import type {WebFeature} from '../../shell/react-bindings';
import {shellManifest} from './manifest';
import {bindDefaultHotkeys} from './shell-features';

/** Feature and workspace-state key for the market overview. */
export const MARKET_OVERVIEW_FEATURE = 'shell.marketOverview';

/** DOM id of the top-bar button that toggles the overview. */
export const MARKET_OVERVIEW_TRIGGER = 'market-overview-trigger';

/** Command toggling the overview over the chart and bottom panels. */
export const TOGGLE_MARKET_OVERVIEW = 'market.overview.toggle';

/**
 * Reads whether the current workspace displays its market overview.
 * @param document Workspace with optional saved feature preferences.
 * @return True when the overview was opened.
 */
export function marketOverviewOpen(document: WorkspaceDocument): boolean {
  const panels = document.panels as
    Readonly<Record<string, unknown>> | undefined;
  const state = panels?.[MARKET_OVERVIEW_FEATURE];
  return (
    state !== null &&
    typeof state === 'object' &&
    'open' in state &&
    state.open === true
  );
}

/**
 * Reads whether the overview feature is active, so the shell only shows the
 * trigger and the overview while the feature is enabled (ADR-0007: turning a
 * feature off must not leave its controls behind).
 * @param statuses Feature statuses published by the registry.
 * @return True when the feature is enabled or deprecated (still active).
 */
export function marketOverviewAvailable(
  statuses: readonly FeatureStatus[]
): boolean {
  const status = statuses.find(row => row.id === MARKET_OVERVIEW_FEATURE);
  return status?.lifecycle === 'ENABLED' || status?.lifecycle === 'DEPRECATED';
}

/**
 * Updates the saved overview visibility.
 * @param runtime Terminal that owns the workspace preferences.
 * @param open True to display the overview, false to show the charts.
 */
export function setMarketOverview(
  runtime: TerminalRuntime,
  open: boolean
): void {
  runtime.dispatch({
    type: 'setPanel',
    featureId: MARKET_OVERVIEW_FEATURE,
    state: {open},
  });
}

/**
 * Registers the overview command and closes it on instrument navigation.
 * @param runtime Terminal runtime for the main workspace.
 * @return Shell feature with a selection subscription released on deactivation.
 */
export function marketOverviewFeature(runtime: TerminalRuntime): WebFeature {
  return {
    manifest: shellManifest(
      MARKET_OVERVIEW_FEATURE,
      'Market overview',
      'Browse market heatmaps alongside the watchlist.'
    ),
    activate(ctx) {
      if (runtime.role !== 'main') return () => undefined;
      ctx.commands.register({
        id: TOGGLE_MARKET_OVERVIEW,
        title: 'Toggle market overview',
        run: () => {
          setMarketOverview(
            runtime,
            !marketOverviewOpen(runtime.workspace.get())
          );
        },
      });
      bindDefaultHotkeys(
        (combo, id) => ctx.hotkeys.bind(combo, id),
        [TOGGLE_MARKET_OVERVIEW]
      );
      let previous = ctx.selection.get();
      let active = true;
      const unsubscribe = ctx.selection.subscribe(next => {
        const navigated =
          previous.chartId !== next.chartId ||
          previous.instrumentId !== next.instrumentId;
        previous = next;
        if (navigated && marketOverviewOpen(runtime.workspace.get())) {
          // Let subscribers finish persisting the navigation before updating
          // the workspace again.
          queueMicrotask(() => {
            if (active && marketOverviewOpen(runtime.workspace.get())) {
              setMarketOverview(runtime, false);
            }
          });
        }
      });
      return () => {
        active = false;
        unsubscribe();
      };
    },
  };
}
