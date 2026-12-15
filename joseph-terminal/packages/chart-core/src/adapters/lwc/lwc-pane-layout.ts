/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Pane layout math of the Lightweight Charts adapter: how
 * the chart height is split between the price pane and the auxiliary
 * panes below it (volume and studies), expressed as stretch factors.
 */

/** Share of the chart height given to the volume pane. */
const VOLUME_PANE_SHARE = 0.14;
/** Share of the chart height given to each study pane. */
const STUDY_PANE_SHARE = 0.16;
/** Smallest share kept for the price pane. */
const MIN_PRICE_PANE_SHARE = 0.45;

/**
 * Computes the stretch factors of every pane: the price pane first, then
 * one factor per auxiliary pane below it.
 * @param auxPaneCount Panes below the price pane (at least one).
 * @param hasVolume Whether the first auxiliary pane is the volume pane.
 * @return Stretch factors, price pane first, one per pane.
 */
export function paneStretchFactors(
  auxPaneCount: number,
  hasVolume: boolean
): number[] {
  const shares = Array.from({length: auxPaneCount}, (_, i) =>
    i === 0 && hasVolume ? VOLUME_PANE_SHARE : STUDY_PANE_SHARE
  );
  // Volume keeps its own share as studies accumulate. Only study panes
  // shrink, so adding indicators cannot squeeze the histogram away.
  const auxTotal = shares.reduce((sum, share) => sum + share, 0);
  const volumeShare = hasVolume ? VOLUME_PANE_SHARE : 0;
  const studyTotal = auxTotal - volumeShare;
  const scale =
    1 - auxTotal < MIN_PRICE_PANE_SHARE
      ? (1 - MIN_PRICE_PANE_SHARE - volumeShare) / studyTotal
      : 1;
  const factors = [1 - volumeShare - studyTotal * scale];
  shares.forEach((share, i) => {
    factors.push(i === 0 && hasVolume ? share : share * scale);
  });
  return factors;
}

/**
 * Normalises stretch factors to shares of the total height, rounded to
 * three decimals.
 * @param factors Current stretch factor of every pane.
 * @return Shares, or null when the factors have no positive total.
 */
export function normalizeShares(factors: readonly number[]): number[] | null {
  const total = factors.reduce((sum, value) => sum + value, 0);
  if (!(total > 0)) return null;
  return factors.map(value => Math.round((value / total) * 1000) / 1000);
}
