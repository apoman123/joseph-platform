/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The chart pane's feature overlay layers: every registered
 * provider draws its layer (orders, positions, ...) while it marks it
 * visible, and the pane's trading settings gate visibility.
 */

'use client';
import {type ChartPort, type OverlayLayer} from '@joseph/chart-core';
import {POSITIONS_LAYER_ID, ORDERS_LAYER_ID} from '@joseph/chart-trading';
import type {InstrumentId, Timeframe} from '@joseph/contracts';
import {useEffect, useMemo, useRef} from 'react';
import type {TerminalRuntime} from '../composition/runtime';

/** Inputs of the feature layers hook. */
export interface FeatureLayerInputs {
  /** Chart port (null before mount). */
  port: ChartPort | null;
  /** Runtime whose chart layer registry is followed. */
  runtime: TerminalRuntime;
  /** Chart identity. */
  chartId: string;
  /** Instrument of the chart. */
  instrumentId: InstrumentId;
  /** Chart timeframe. */
  timeframe: Timeframe;
  /** Time the pane shows data up to (replay cursor). */
  atMs: number | null;
  /** Whether order layers are shown. */
  showOrders: boolean;
  /** Whether position layers are shown. */
  showPositions: boolean;
}

/**
 * Follows the chart layer registry: each provider's store is subscribed
 * and its layer is applied while its setting keeps it visible; removing a
 * provider removes its layer.
 * @param inputs Hook inputs.
 */
export function useFeatureLayers(inputs: FeatureLayerInputs): void {
  const {
    atMs,
    chartId,
    instrumentId,
    port,
    runtime,
    showOrders,
    showPositions,
    timeframe,
  } = inputs;
  // Feature overlay layers, shown when their provider marks them visible.
  const layerVisibility = useMemo(
    () =>
      new Map<string, boolean>([
        [ORDERS_LAYER_ID, showOrders],
        [POSITIONS_LAYER_ID, showPositions],
      ]),
    [showOrders, showPositions]
  );
  const visibilityRef = useRef(layerVisibility);
  visibilityRef.current = layerVisibility;
  const latestLayers = useRef(new Map<string, OverlayLayer>());
  useEffect(() => {
    if (!port) return;
    const latest = latestLayers.current;
    const applied = new Set<string>();
    const apply = (layer: OverlayLayer) => {
      latestLayers.current.set(layer.layerId, layer);
      const visible = visibilityRef.current.get(layer.layerId) ?? true;
      port.setOverlayLayer({...layer, visible: layer.visible && visible});
      applied.add(layer.layerId);
    };
    const subscriptions: Array<() => void> = [];
    const attach = () => {
      for (const off of subscriptions.splice(0)) {
        off();
      }
      for (const id of applied) {
        port.removeOverlayLayer(id);
      }
      applied.clear();
      for (const provider of runtime.chartLayers.providers.get()) {
        const store = provider({chartId, instrumentId, timeframe, atMs});
        let current: string | null = null;
        const handle = (layer: OverlayLayer | null) => {
          if (current && (!layer || layer.layerId !== current)) {
            port.removeOverlayLayer(current);
            applied.delete(current);
          }
          current = layer?.layerId ?? null;
          if (layer) apply(layer);
        };
        subscriptions.push(store.subscribe(handle));
        handle(store.get());
      }
    };
    attach();
    const offProviders = runtime.chartLayers.providers.subscribe(attach);
    return () => {
      offProviders();
      for (const off of subscriptions.splice(0)) {
        off();
      }
      for (const id of applied) {
        port.removeOverlayLayer(id);
      }
      latest.clear();
    };
  }, [port, chartId, instrumentId, timeframe, atMs, runtime]);
  useEffect(() => {
    if (!port) return;
    for (const layer of latestLayers.current.values()) {
      const visible = layerVisibility.get(layer.layerId) ?? true;
      port.setOverlayLayer({...layer, visible: layer.visible && visible});
    }
  }, [port, layerVisibility]);
}
