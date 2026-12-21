/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Full stack: the order-flow depth ladder against the real
 * engine. A venue the engine serves no book for answers with the engine's
 * honest error and never a fabricated ladder.
 *
 * The DEMO venue publishes no live book: its orderbook stream channel is
 * refused ("the DEMO venue has no live order book"), and the widget must
 * surface that refusal honestly while it keeps refreshing over REST.
 *
 * KNOWN ENGINE BUG (reported, not fixed here): the refusal is recorded in
 * the book guard of `market-core/src/books.rs` (`REJECTED_FOR`, 60 s),
 * which also blocks the REST `/v1/market/orderbook` snapshot for the same
 * instrument — although the DEMO venue is a snapshots-only provider whose
 * REST path works fine on its own. Repro: `GET /v1/market/orderbook` of
 * `mock:perp:BTCUSD` answers 200; after one orderbook-channel stream
 * subscription the same GET answers 422 for 60 s, then recovers. The
 * widget's designed steady state (ladder over REST plus the stream note)
 * therefore only appears after the guard expires, so these tests pin the
 * honest refusal state instead of the ladder.
 */

import {expect} from '@playwright/test';
import {test, loadOnDemoVenue} from './fixtures';
import {loadTerminal, openPanel} from '../e2e/trading-helpers';

test('a venue the engine serves no book for errors honestly', async ({
  page,
}) => {
  // The default chart is a Binance instrument; the test backend enables
  // only the mock venue, whose book port knows no such instrument.
  await loadTerminal(page);
  await openPanel(page, 'Order flow');
  const error = page.getByTestId('order-flow-error');
  await expect(error).toBeVisible();
  await expect(error).toContainText(/load the book/);
  await expect(error).toContainText(/unknown DEMO instrument/);
  // No ladder is fabricated for a market the engine serves no book for.
  await expect(page.getByTestId('order-flow-ladder')).toHaveCount(0);
  await expect(page.getByTestId('order-flow-no-book')).toHaveCount(0);
});

test('the DEMO venue book refusal reaches the widget honestly', async ({
  page,
}) => {
  await loadOnDemoVenue(page);
  await openPanel(page, 'Order flow');
  // The widget follows the chart's symbol.
  await expect(page.getByTestId('order-flow-symbol')).toHaveText(
    /^(BTCUSD|BTC-USD DEMO)$/
  );
  // The DEMO venue publishes no live book: its orderbook stream is
  // refused, and the refusal reaches the widget (the guard it sets also
  // fails the widget's REST refresh — see the known engine bug above).
  // Either way the widget reports the engine's refusal verbatim instead
  // of inventing a ladder, and stays alive with its refresh control.
  const error = page.getByTestId('order-flow-error');
  await expect(error).toBeVisible({timeout: 20_000});
  await expect(error).toContainText(/the DEMO venue has no live order book/);
  await expect(page.getByTestId('order-flow-refresh')).toBeAttached();
});
