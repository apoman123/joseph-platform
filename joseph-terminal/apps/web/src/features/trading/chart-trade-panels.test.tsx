/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Tests for chart trading tags: × cancels an order and closes
 * a position after a confirmation, the position line shows live P&L, and
 * fills raise a notification.
 */

import type {OverlayLayer} from '@joseph/chart-core';
import {CANCEL_ACTION, CLOSE_ACTION} from '@joseph/chart-trading';
import type {Fill, OrderIntentRequest} from '@joseph/contracts';
import {act, screen, waitFor} from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import {afterEach, describe, expect, it} from 'vitest';
import {TRADING_FEATURE} from './index';
import {
  renderFeature,
  type FakeContext,
  type RenderedFeature,
} from './testing/fake-context';
import {fillMessage} from './trading-runtime';

let rendered: RenderedFeature | null = null;

afterEach(() => {
  rendered?.dispose();
  rendered = null;
});

/**
 * Renders the ticket once its precision has loaded.
 * @return Rendered feature.
 */
async function renderTicket(): Promise<RenderedFeature> {
  rendered = await renderFeature(
    TRADING_FEATURE,
    'side-panel',
    'trading.ticket',
    undefined
  );
  await screen.findByText('Lot size 0.001, minimum 0.001');
  return rendered;
}

/**
 * Reads a trading layer as the BTC chart shows it now.
 * @param ctx Fake context.
 * @param layerId Layer id.
 * @return Layer, or null.
 */
function layer(ctx: FakeContext, layerId: string): OverlayLayer | null {
  for (const provider of ctx.layerProviders) {
    const found = provider({
      chartId: 'c',
      instrumentId: 'mock:perp:BTCUSD',
      timeframe: '5m',
    }).get();
    if (found?.layerId === layerId) return found;
  }
  return null;
}

/** A paper order on the DEMO BTC perpetual. */
const ORDER: OrderIntentRequest = {
  account_id: 'acct-paper-demo',
  instrument_id: 'mock:perp:BTCUSD',
  side: 'buy',
  position_effect: 'open',
  order_type: 'limit',
  quantity_base: '0.01',
  limit_price: '90000',
  time_in_force: 'GTC',
  reduce_only: false,
  mode: 'PAPER',
  source: 'MANUAL_TICKET',
};

/**
 * Presses a tag button until the runtime knows its line's model.
 * @param ctx Fake context.
 * @param layerId Layer.
 * @param modelId Model.
 * @param actionId Button.
 * @param panel Test id of the panel that should open.
 */
async function press(
  ctx: FakeContext,
  layerId: string,
  modelId: string,
  actionId: string,
  panel: string
): Promise<void> {
  await waitFor(() => {
    act(
      () =>
        void ctx.events.emit('chart.overlayAction', {
          chartId: 'c',
          instrumentId: 'mock:perp:BTCUSD',
          layerId,
          modelId,
          actionId,
        })
    );
    expect(screen.getByTestId(panel)).toBeInTheDocument();
  });
}

describe('chart trading tags', () => {
  it('cancels an order from the × on its tag after confirming', async () => {
    const {ctx} = await renderTicket();
    const response = await ctx.broker.submitIntent(ORDER, 'tag-cancel');
    const orderId = response.orders[0]?.order_id ?? '';
    await waitFor(
      async () =>
        void expect((await ctx.broker.listOrders()).orders[0]?.state).toBe(
          'ACKNOWLEDGED'
        )
    );
    // The order line carries the ×.
    await waitFor(() => {
      const model = layer(ctx, 'chart-trading:orders')?.models[0];
      expect(model?.kind === 'price-line' && model.actions?.[0]?.id).toBe(
        CANCEL_ACTION
      );
    });
    await press(
      ctx,
      'chart-trading:orders',
      orderId,
      CANCEL_ACTION,
      'cancel-panel'
    );
    expect(screen.getByTestId('cancel-panel')).toHaveTextContent(
      'Cancel buy limit 0.01 at 90,000.0?'
    );
    await userEvent
      .setup()
      .click(screen.getByRole('button', {name: 'Cancel order'}));
    await waitFor(
      async () =>
        void expect(
          ['CANCEL_PENDING', 'CANCELED'].includes(
            (await ctx.broker.listOrders()).orders[0]?.state ?? ''
          )
        ).toBe(true)
    );
    expect(ctx.notifications.map(n => n.message)).toContain(
      'Cancel requested. The order is canceled once the venue confirms.'
    );
    expect(screen.queryByTestId('cancel-panel')).toBe(null);
  });

  it('closes a position from the × on its tag and shows its P&L', async () => {
    const {ctx} = await renderTicket();
    await ctx.broker.submitIntent(
      {...ORDER, order_type: 'market', limit_price: null},
      'tag-close'
    );
    await waitFor(
      async () =>
        void expect(
          (await ctx.broker.listPositions()).positions.some(
            p => p.side === 'long'
          )
        ).toBe(true)
    );
    const [position] = (await ctx.broker.listPositions()).positions;
    if (!position) throw new Error('no position');
    await waitFor(() => {
      const entry = layer(ctx, 'chart-trading:positions')?.models[0];
      expect(entry?.kind === 'price-line' && entry.label).toMatch(
        /^Long 0\.010 · P&L [+-]?[\d,]+\.\d\d$/
      );
      expect(entry?.kind === 'price-line' && entry.actions?.[0]?.id).toBe(
        CLOSE_ACTION
      );
    });
    await press(
      ctx,
      'chart-trading:positions',
      `${position.position_id}:entry`,
      CLOSE_ACTION,
      'close-panel'
    );
    const close = await screen.findByRole('button', {name: 'Close position'});
    await waitFor(() => void expect(close).toBeEnabled());
    await userEvent.setup().click(close);
    await waitFor(
      async () =>
        void expect(
          (await ctx.broker.listPositions()).positions.every(
            p => p.side === 'flat'
          )
        ).toBe(true)
    );
    expect(ctx.notifications.map(n => n.message)).toContain(
      'Close sent as a reduce-only order. The position updates when the venue fills it.'
    );
  });

  it('notifies fills', async () => {
    const {ctx} = await renderTicket();
    await ctx.broker.submitIntent(
      {...ORDER, order_type: 'market', limit_price: null},
      'fill-toast'
    );
    await waitFor(
      () =>
        void expect(
          ctx.notifications.some(n =>
            /^Bought 0\.01 BTCUSD at /.test(n.message)
          )
        ).toBe(true)
    );
    const fill: Fill = {
      fill_id: 'f-1',
      order_id: 'o-1',
      account_id: 'acct',
      instrument_id: 'mock:perp:BTCUSD',
      exchange_fill_id: 'x-1',
      side: 'sell',
      price: '95000.5',
      quantity_base: '2',
      fee: '0',
      fee_asset: 'USD',
      liquidity: 'taker',
      ts_ms: 1,
      mode: 'LIVE',
    };
    expect(fillMessage(fill)).toBe('Sold 2 BTCUSD at 95,000.5');
    expect(fillMessage({...fill, mode: 'PAPER'})).toBe(
      'Sold 2 BTCUSD at 95,000.5 (paper)'
    );
  });
});
