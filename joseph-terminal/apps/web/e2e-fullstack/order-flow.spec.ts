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
 * refused ("the DEMO venue has no live order book"), while its REST
 * snapshots work standalone. The engine's book guard (`REJECTED_FOR` in
 * `market-core/src/books.rs`) used to let that stream refusal poison the
 * REST snapshot path for 60 s — the guard is now scoped to venues with a
 * live feed, so a stream refusal never degrades the REST snapshot. The
 * widget therefore reaches its designed steady state for the DEMO venue
 * right away: the ladder over REST plus the stream note.
 *
 * The widget's no-book pattern (`/no (rust )?order book|not served/i`)
 * needs no widening for that fix: it classifies REST failures of markets
 * the engine serves no book for at all (the router's "no Rust order
 * book", a portless server's "not served"), and a stream refusal on a
 * snapshot-capable venue never reaches it — the refusal surfaces as the
 * stream note while the ladder degrades to REST.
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

test('the DEMO venue serves its ladder over REST despite the stream refusal', async ({
  page,
}) => {
  await loadOnDemoVenue(page);
  await openPanel(page, 'Order flow');
  // The widget follows the chart's symbol.
  await expect(page.getByTestId('order-flow-symbol')).toHaveText(
    /^(BTCUSD|BTC-USD DEMO)$/
  );
  // The DEMO venue publishes no live book: its orderbook stream is
  // refused and the refusal reaches the widget as a stream note. It no
  // longer fails the widget's REST refresh — the engine's book guard
  // scopes stream refusals to venues with a live feed.
  const note = page.getByTestId('order-flow-stream-note');
  await expect(note).toBeVisible({timeout: 20_000});
  await expect(note).toContainText(/the DEMO venue has no live order book/);
  // The designed steady state: the ladder over REST, no error and no
  // no-book sentence for a market the venue serves, refresh alive.
  await expect(page.getByTestId('order-flow-ladder')).toBeVisible();
  await expect(page.getByTestId('order-flow-error')).toHaveCount(0);
  await expect(page.getByTestId('order-flow-no-book')).toHaveCount(0);
  await expect(page.getByTestId('order-flow-refresh')).toBeAttached();
});
