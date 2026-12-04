/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/** @fileoverview Persisted market overview state and its terminal command. */

import type {WorkspaceDocument} from '@joseph/contracts';
import type {TerminalRuntime} from '../../composition/runtime';
import type {WebFeature} from '../../shell/react-bindings';
import {shellManifest} from './manifest';
import {bindDefaultHotkeys} from './shell-features';

/** Feature and workspace-state key for the market overview. */
const OVERVIEW = 'shell.marketOverview';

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
  const state = panels?.[OVERVIEW];
  return (
    state !== null &&
    typeof state === 'object' &&
    'open' in state &&
    state.open === true
  );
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
  runtime.dispatch({type: 'setPanel', featureId: OVERVIEW, state: {open}});
}

/**
 * Registers the overview command and closes it on instrument navigation.
 * @param runtime Terminal runtime for the main workspace.
 * @return Shell feature with a selection subscription released on deactivation.
 */
export function marketOverviewFeature(runtime: TerminalRuntime): WebFeature {
  return {
    manifest: shellManifest(
      OVERVIEW,
      'Market overview',
      'Browse market heatmaps alongside the watchlist.'
    ),
    activate(ctx) {
      if (runtime.role !== 'main') return () => undefined;
      ctx.commands.register({
        id: TOGGLE_MARKET_OVERVIEW,
        title: 'Toggle market overview',
        run: () =>
          void setMarketOverview(
            runtime,
            !marketOverviewOpen(runtime.workspace.get())
          ),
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
