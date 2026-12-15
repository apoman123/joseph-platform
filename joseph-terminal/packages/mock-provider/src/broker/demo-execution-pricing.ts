/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Pure instrument and price helpers of the DEMO execution
 * client: the tick ladder of an instrument, the rounding of prices to it
 * and the cash-security classification its checks use.
 */

import {Decimal, type Instrument} from '@joseph/contracts';

/**
 * Returns the tick size at a price: the last `tick_ladder` step whose
 * `min_price` the price reaches (Taiwan ladders), else `tick_size`.
 * @param instrument Instrument, or null for the default 0.01 tick.
 * @param price Price in the quote currency.
 * @return Tick size in the quote currency.
 */
export function tickAt(instrument: Instrument | null, price: Decimal): Decimal {
  let tick = Decimal.parse(instrument?.tick_size ?? '0.01');
  const ladder = [...(instrument?.tick_ladder ?? [])].sort((a, b) =>
    Decimal.parse(a.min_price).cmp(Decimal.parse(b.min_price))
  );
  for (const step of ladder) {
    if (price.cmp(Decimal.parse(step.min_price)) >= 0) {
      tick = Decimal.parse(step.tick_size);
    }
  }
  return tick;
}

/**
 * Rounds a price to the nearest tick of the ladder step it falls in, the
 * rounding new orders and amendments share.
 * @param instrument Instrument, or null for the default 0.01 tick.
 * @param price Price in the quote currency.
 * @return Rounded price.
 */
export function roundToTick(
  instrument: Instrument | null,
  price: Decimal
): Decimal {
  return price.roundToStep(tickAt(instrument, price));
}

/**
 * Returns whether an instrument is a cash security (stock or ETF).
 * @param instrument Instrument, or null when unknown (not a security).
 * @return True for stocks and ETFs.
 */
export function isSecurity(instrument: Instrument | null): boolean {
  const type = instrument?.key.market_type;
  return type === 'stock' || type === 'etf';
}
