/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview End-to-end: quick price alerts with a frequency, expiry and
 * message in the Alert manager (DEMO mode).
 */

import {expect, test} from '@playwright/test';
import {loadTerminal, openPanel} from './trading-helpers';

test('a price alert is listed by its message title and can be paused', async ({
  page,
}) => {
  await loadTerminal(page);
  await openPanel(page, 'Alerts');
  await page.getByRole('tab', {name: 'Alert manager', exact: true}).click();
  const create = page.getByTestId('alert-create');
  await expect(create).toBeEnabled({timeout: 10_000});
  await create.click();
  const dialog = page.getByRole('dialog', {name: 'Create alert'});
  await dialog.getByTestId('alert-type').selectOption('price');
  await dialog.getByTestId('alert-price-operator').selectOption('crossing_up');
  await dialog.getByTestId('alert-price-value').fill('70000');
  await dialog.getByTestId('alert-frequency').selectOption('every_time');
  await dialog.getByTestId('alert-expiry').selectOption('30');
  await dialog
    .getByTestId('alert-message')
    .fill('BTC above 70k\n{{ticker}} at {{close}}');
  await expect(dialog).toContainText('{{timenow}}');
  await dialog.getByTestId('alert-save').click();
  await expect(dialog).toBeHidden();
  const jobs = page.getByRole('table', {name: 'Alert jobs'});
  const row = jobs.locator('tbody tr').first();
  await expect(row).toContainText('BTC above 70k');
  await expect(row).toContainText('Price crossing up 70000');
  await expect(row).toContainText('Every time');
  const state = row.locator('[data-testid^="alert-state-"]');
  await expect(state).toHaveText('Active');
  await row.getByRole('button', {name: 'Pause'}).click();
  await expect(state).toHaveText('Paused');
  await row.getByRole('button', {name: 'Edit'}).click();
  const edit = page.getByRole('dialog', {name: 'Edit alert'});
  await expect(edit.getByTestId('alert-frequency')).toHaveValue('every_time');
  await expect(edit.getByTestId('alert-message')).toHaveValue(
    'BTC above 70k\n{{ticker}} at {{close}}'
  );
});
