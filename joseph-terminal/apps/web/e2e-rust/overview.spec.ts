/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/** @fileoverview Checks fixture boards and the Rust market stream in Chromium. */

import {expect, test} from '@playwright/test';

test('switches markets and periods, zooms by keyboard, and opens a fixture chart', async ({
  page,
}) => {
  await page.goto('/');
  const board = page.getByRole('region', {name: 'Market overview'});
  await expect(board).toBeVisible();
  await expect(board.getByText('S&P 500 sample', {exact: false})).toBeVisible();
  await board
    .getByRole('combobox', {name: 'Market', exact: true})
    .selectOption('india');
  await expect(
    board.getByText('NIFTY 500 sample', {exact: false})
  ).toBeVisible();
  await board
    .getByRole('combobox', {name: 'Period', exact: true})
    .selectOption('1Y');

  const tile = board.getByRole('button', {name: /VARN.*Open chart/});
  await tile.focus();
  const tooltip = page.getByRole('tooltip');
  await expect(tooltip).toContainText('Varna Systems');
  await expect(tooltip).toContainText('INR');

  const sector = board.getByRole('button', {name: /Information Technology/});
  await sector.click();
  await expect(board.getByRole('button', {name: 'All sectors'})).toBeFocused();
  await expect(
    board.getByRole('button', {name: /KAML.*Open chart/})
  ).toHaveCount(0);
  await page.keyboard.press('Escape');
  await expect(sector).toBeFocused();
  await expect(
    board.getByRole('button', {name: /KAML.*Open chart/})
  ).toBeVisible();

  await tile.press('Enter');
  const chart = page.getByRole('region', {name: /VARN/});
  await expect(chart).toBeVisible();
  await expect(chart.getByRole('img', {name: /11 bars/})).toBeVisible();
  await page.keyboard.press('Alt+m');
  await expect(board).toBeVisible();
  await expect(
    board.getByRole('combobox', {name: 'Market', exact: true})
  ).toHaveValue('india');
});

test('renders spot and perpetual candles after a fixture stream interruption', async ({
  page,
}) => {
  await page.setViewportSize({width: 390, height: 840});
  const errors: string[] = [];
  page.on('pageerror', error => errors.push(error.message));
  await page.goto('/');
  const board = page.getByRole('region', {name: 'Market overview'});
  await board
    .getByRole('combobox', {name: 'Market', exact: true})
    .selectOption('crypto');
  const tile = board.getByRole('button', {name: /BTC.*Open chart/});
  await tile.hover();
  await expect(page.getByRole('tooltip')).toContainText('Bitcoin');
  await tile.click();

  const chart = page.getByRole('region', {name: 'BTCUSDT'});
  await expect(
    chart.getByText('Synthetic Binance fixture', {exact: false})
  ).toBeVisible();
  await expect(chart.getByText('Live · Backfill received')).toBeVisible();
  const canvas = chart.getByRole('img', {name: /BTCUSDT candlestick chart/});
  await expect(canvas).toBeVisible();
  const painted = await canvas.evaluate((element: HTMLCanvasElement) => {
    const context = element.getContext('2d');
    return context
      ?.getImageData(0, 0, element.width, element.height)
      .data.some(value => value > 0);
  });
  expect(painted).toBe(true);
  await chart.getByLabel('Chart type').selectOption('heikin-ashi');
  await expect(
    chart.getByRole('img', {name: /BTCUSDT Heikin-Ashi chart/})
  ).toBeVisible();
  await chart.getByLabel('Chart type').selectOption('candles');

  await chart.getByLabel('Contract').selectOption('binance:perp:BTCUSDT');
  await expect(chart.getByText('Live · Backfill received')).toBeVisible();
  await chart.getByLabel('Interval').selectOption('5m');
  await expect(chart.getByText('Live', {exact: true})).toBeVisible();
  await chart.getByLabel('Interval').selectOption('1M');
  await expect(chart.getByText('Live', {exact: true})).toBeVisible();
  expect(errors).toEqual([]);
});
