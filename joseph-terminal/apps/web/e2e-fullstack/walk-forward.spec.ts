/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Full stack: the Strategy Lab's walk-forward validation
 * runs on the real market engine. The engine splits the DEMO venue's
 * history into folds, runs the selected built-in strategy in-sample and
 * out-of-sample on each and answers with the verdict band, the
 * robustness score and the per-fold table — never a DEMO report. The
 * engine's refusals are pinned too: the SMA200 strategies (their warmup
 * exceeds typical fold sizes), an out-of-range fold count, an unknown
 * request field (the deny-unknown-fields contract the client sends
 * exactly) and too little data. The DEMO-mode refusal is covered by the
 * main suite.
 */

import {expect} from '@playwright/test';
import {test, loadOnDemoVenue} from './fixtures';
import {API, TOKEN} from '../playwright.fullstack.config';
import {openPanel} from '../e2e/trading-helpers';

/** Authorization header for calling the engine directly. */
const AUTH = {Authorization: `Bearer ${TOKEN}`};

/** The walk-forward request the UI sends, for the API-level pins. */
const BASE_REQUEST = {
  instrument_id: 'mock:perp:BTCUSD',
  timeframe: '5m',
  limit: 500,
  script_id: 'builtin:ema-trend-long',
  n_splits: 3,
  train_ratio: 0.7,
  inputs: {},
  settings: {initial_capital: 10_000, commission_pct: 0, slippage_pct: 0},
};

test('walk-forward validates a built-in strategy on the engine', async ({
  page,
}) => {
  await loadOnDemoVenue(page);
  await openPanel(page, 'Strategy');
  await page
    .getByRole('combobox', {name: 'Strategy script'})
    .selectOption('builtin:rsi-reversion-short');
  await page.getByRole('tab', {name: 'Backtest', exact: true}).click();

  const section = page.getByTestId('walk-forward');
  await section.getByRole('button', {name: 'Run walk-forward'}).click();

  // The engine's folds and verdict render — six strategy slices run on the
  // engine's bars, so the run takes its time.
  const report = page.getByTestId('walk-forward-report');
  await expect(report).toBeVisible({timeout: 60_000});
  // The verdict band is one of the engine's four, with its score.
  await expect(report.locator('.j-badge').first()).toHaveText(
    /^(ROBUST|MODERATE|WEAK|OVERFITTED)$/
  );
  await expect(report.locator('strong.j-tabular').first()).toHaveText(
    /^\d+\.\d{2}$/
  );
  // The fold averages and the out-of-sample aggregate against buy-and-hold.
  await expect(report.getByText('Avg train return')).toBeVisible();
  await expect(report.getByText('Avg test return')).toBeVisible();
  await expect(report.getByText('Buy & hold')).toBeVisible();
  await expect(report.getByText(/^(\d) of 3$/)).toBeVisible();
  // The per-fold table: three folds with their train and test windows.
  const folds = report.getByRole('table', {name: 'Walk-forward folds'});
  await expect(folds.getByTestId('walk-forward-fold-1')).toBeVisible();
  await expect(folds.getByTestId('walk-forward-fold-2')).toBeVisible();
  await expect(folds.getByTestId('walk-forward-fold-3')).toBeVisible();
  await expect(folds.getByTestId('walk-forward-fold-1')).toContainText(/bars/);
  // The ported caveat renders, and the report is the engine's — never a
  // DEMO fabrication.
  await expect(report.getByText(/regime consistency/)).toBeVisible();
  await expect(report.getByText(/Demo report/)).toHaveCount(0);
  await page.screenshot({
    path: 'test-results-fullstack/walk-forward-engine.png',
  });
});

test('the engine refuses the SMA200 strategies at the walk-forward run', async ({
  page,
}) => {
  await loadOnDemoVenue(page);
  await openPanel(page, 'Strategy');
  await page
    .getByRole('combobox', {name: 'Strategy script'})
    .selectOption('plugin:classic:classic_triple_ema');
  await page.getByRole('tab', {name: 'Backtest', exact: true}).click();

  const section = page.getByTestId('walk-forward');
  await section.getByRole('button', {name: 'Run walk-forward'}).click();
  // The refusal names the warmup problem and points at the plain backtest.
  await expect(
    section.getByText(
      /requires SMA200 warmup \(~220 bars\) which exceeds typical walk-forward fold sizes/
    )
  ).toBeVisible({timeout: 30_000});
  await expect(
    section.getByText(/run it as a plain backtest instead/)
  ).toBeVisible();
  await expect(page.getByTestId('walk-forward-report')).toHaveCount(0);
});

test('the walk-forward route pins its request contract', async ({request}) => {
  const url = `${API.NEXT_PUBLIC_MARKET_API_URL}/v1/backtests/walk-forward`;

  // An out-of-range fold count is refused with its field error.
  const splits = await request.post(url, {
    headers: AUTH,
    data: {...BASE_REQUEST, n_splits: 1},
  });
  expect(splits.status()).toBe(422);
  const splitsBody = (await splits.json()) as {
    code: string;
    field_errors: Array<{field: string; message: string}>;
  };
  expect(splitsBody.code).toBe('VALIDATION_FAILED');
  expect(splitsBody.field_errors).toContainEqual(
    expect.objectContaining({field: 'body.n_splits'})
  );

  // The engine denies unknown fields exactly as the client sends them.
  const unknown = await request.post(url, {
    headers: AUTH,
    data: {...BASE_REQUEST, bogus: 1},
  });
  expect(unknown.status()).toBe(422);
  const unknownBody = (await unknown.json()) as {
    code: string;
    field_errors: Array<{field: string; message: string}>;
  };
  expect(unknownBody.code).toBe('VALIDATION_FAILED');
  expect(
    unknownBody.field_errors.some(e => /unknown field `bogus`/.test(e.message))
  ).toBe(true);

  // Too little history is an honest MISSING_DATA, never a fabricated run.
  const little = await request.post(url, {
    headers: AUTH,
    data: {...BASE_REQUEST, limit: 30},
  });
  expect(little.status()).toBe(422);
  const littleBody = (await little.json()) as {code: string; message: string};
  expect(littleBody.code).toBe('MISSING_DATA');
  expect(littleBody.message).toMatch(/not enough data .* for 3 splits/);
});
