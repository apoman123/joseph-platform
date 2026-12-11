/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Price-scale labels the chart settings switch on: the
 * previous session's close, the high and low of the bars in view, and the
 * best bid and ask where the venue reports them. They are price lines of
 * one overlay layer, so each gets its label on the scale.
 */

import type {
  ChartBar,
  ChartPort,
  OverlayLayer,
  PriceLineOverlay,
} from '@joseph/chart-core';
import {
  TIMEFRAME_MS,
  type BarCalendar,
  type Timeframe,
} from '@joseph/contracts';
import type {ScaleLabels} from '@joseph/terminal-shell';
import {useEffect, useState, type RefObject} from 'react';
import type {TerminalRuntime} from '../composition/runtime';

/** Layer id of the scale labels. */
export const SCALE_LABELS_LAYER_ID = 'chart.scale-labels';

/** Interval of the best bid and ask refresh. */
const QUOTE_REFRESH_MS = 5_000;

/**
 * Returns the previous session's close: the close of the last bar before
 * the session (day) of the latest bar; for daily and longer bars, the
 * previous bar's close.
 * @param bars Bars shown, oldest first.
 * @param timeframe Chart timeframe.
 * @param calendar Session calendar of the instrument.
 * @return Close, or null without an earlier session.
 */
export function previousClose(
  bars: readonly ChartBar[],
  timeframe: Timeframe,
  calendar: Pick<BarCalendar, 'floor'>
): number | null {
  const last = bars.at(-1);
  if (!last) return null;
  if (TIMEFRAME_MS[timeframe] >= TIMEFRAME_MS['1d']) {
    return bars.at(-2)?.close ?? null;
  }
  const sessionStart = calendar.floor('1d', last.timeMs);
  for (let i = bars.length - 1; i >= 0; i -= 1) {
    const bar = bars[i];
    if (bar && bar.timeMs < sessionStart) return bar.close;
  }
  return null;
}

/**
 * Returns the highest high and lowest low of the bars between two times.
 * @param bars Bars, oldest first.
 * @param fromMs First time in view (UTC ms).
 * @param toMs Last time in view (UTC ms).
 * @return Extremes, or null without bars in view.
 */
export function visibleExtremes(
  bars: readonly ChartBar[],
  fromMs: number,
  toMs: number
): {high: number; low: number} | null {
  let high = Number.NEGATIVE_INFINITY;
  let low = Number.POSITIVE_INFINITY;
  for (const bar of bars) {
    if (bar.timeMs < fromMs || bar.timeMs > toMs) continue;
    high = Math.max(high, bar.high);
    low = Math.min(low, bar.low);
  }
  return Number.isFinite(high) && Number.isFinite(low) ? {high, low} : null;
}

/** Prices the labels show; null hides a label. */
export interface ScaleLabelPrices {
  /** Previous session's close. */
  previousClose: number | null;
  /** Highest high in view. */
  high: number | null;
  /** Lowest low in view. */
  low: number | null;
  /** Best bid. */
  bid: string | null;
  /** Best ask. */
  ask: string | null;
}

/**
 * Builds the label layer.
 * @param prices Prices to label.
 * @param labels Which labels are on.
 * @param decimals Decimals of numeric prices.
 * @return Overlay layer (empty when every label is off).
 */
export function scaleLabelLayer(
  prices: ScaleLabelPrices,
  labels: Pick<ScaleLabels, 'previous_close' | 'high_low' | 'bid_ask'>,
  decimals: number
): OverlayLayer {
  const models: PriceLineOverlay[] = [];
  const line = (
    id: string,
    price: number | string | null,
    label: string,
    tone: PriceLineOverlay['tone'],
    lineStyle: PriceLineOverlay['lineStyle']
  ) => {
    if (price === null) return;
    const text = typeof price === 'number' ? price.toFixed(decimals) : price;
    if (!/^-?\d+(\.\d+)?$/.test(text)) return;
    models.push({kind: 'price-line', id, price: text, tone, lineStyle, label});
  };
  if (labels.previous_close) {
    line('prev-close', prices.previousClose, 'Prev close', 'muted', 'dashed');
  }
  if (labels.high_low) {
    line('high', prices.high, 'High', 'neutral', 'dotted');
    line('low', prices.low, 'Low', 'neutral', 'dotted');
  }
  if (labels.bid_ask) {
    line('bid', prices.bid, 'Bid', 'bid', 'solid');
    line('ask', prices.ask, 'Ask', 'ask', 'solid');
  }
  return {layerId: SCALE_LABELS_LAYER_ID, zIndex: 5, visible: true, models};
}

/**
 * Keeps the scale labels of a chart on its port.
 * @param port Chart port, or null before mount.
 * @param runtime Runtime (market snapshots for bid and ask).
 * @param instrumentId Chart instrument.
 * @param timeframe Chart timeframe.
 * @param calendar Session calendar.
 * @param labels Label switches.
 * @param shownRef Bars shown (truncated during replay).
 * @param lastBar Latest bar shown, which changes whenever bars do.
 * @param decimals Decimals of numeric prices.
 * @param live Whether the chart shows live data (bid and ask are hidden in
 *     replay).
 */
export function useScaleLabels(
  port: ChartPort | null,
  runtime: TerminalRuntime,
  instrumentId: string,
  timeframe: Timeframe,
  calendar: BarCalendar,
  labels: ScaleLabels,
  shownRef: RefObject<readonly ChartBar[]>,
  lastBar: ChartBar | null,
  decimals: number,
  live: boolean
): void {
  const [range, setRange] = useState<{fromMs: number; toMs: number} | null>(
    null
  );
  const [quote, setQuote] = useState<{bid: string | null; ask: string | null}>({
    bid: null,
    ask: null,
  });
  const highLow = labels.high_low;
  useEffect(() => {
    if (!port || !highLow) return;
    setRange(port.serialize().visibleRange);
    return port.on('visibleRangeChange', next => void setRange(next));
  }, [port, highLow]);
  const bidAsk = labels.bid_ask && live;
  useEffect(() => {
    setQuote({bid: null, ask: null});
    if (!bidAsk) return;
    let alive = true;
    const load = () =>
      void runtime.clients.market
        .getSnapshot(instrumentId)
        .then(snapshot => {
          if (alive) {
            setQuote({
              bid: snapshot.best_bid ?? null,
              ask: snapshot.best_ask ?? null,
            });
          }
        })
        .catch(() => undefined);
    load();
    const timer = setInterval(load, QUOTE_REFRESH_MS);
    return () => {
      alive = false;
      clearInterval(timer);
    };
  }, [bidAsk, instrumentId, runtime]);
  const {previous_close: prevOn} = labels;
  useEffect(() => {
    if (!port) return;
    const bars = shownRef.current ?? [];
    const extremes =
      highLow && range ? visibleExtremes(bars, range.fromMs, range.toMs) : null;
    const layer = scaleLabelLayer(
      {
        previousClose: prevOn ? previousClose(bars, timeframe, calendar) : null,
        high: extremes?.high ?? null,
        low: extremes?.low ?? null,
        bid: bidAsk ? quote.bid : null,
        ask: bidAsk ? quote.ask : null,
      },
      {previous_close: prevOn, high_low: highLow, bid_ask: bidAsk},
      decimals
    );
    if (layer.models.length === 0) port.removeOverlayLayer(layer.layerId);
    else port.setOverlayLayer(layer);
  }, [
    port,
    shownRef,
    lastBar,
    range,
    quote,
    prevOn,
    highLow,
    bidAsk,
    timeframe,
    calendar,
    decimals,
  ]);
  useEffect(
    () => () => void port?.removeOverlayLayer(SCALE_LABELS_LAYER_ID),
    [port]
  );
}
