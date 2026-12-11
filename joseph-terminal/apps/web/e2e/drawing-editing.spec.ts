/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Browser tests (DEMO) of drawing editing: multi-selection
 * with a group move and undo, the structured Fibonacci levels panel, the
 * first-party tools that replaced reference-only kinds, visibility on
 * intervals, templates, and the hide-all and remove-all modes. Sharing
 * one live store between two charts of an instrument is covered by
 * `terminal.spec.ts` ("shares live drawings between two charts").
 */

import {expect, test, type Page} from '@playwright/test';
import {openPanel} from './trading-helpers';
import {
  BTC_DRAWINGS_KEY,
  clickChart,
  dragOnChart,
  firstCanvas,
  openTerminal,
  pickTimeframe,
  savedTools,
} from './support';

/** A stored drawing as these tests read it. */
interface Saved {
  /** Tool id. */
  tool_id: string;
  /** Anchors. */
  anchors: Array<{time_ms: number; price: string}>;
  /** Style. */
  style: {color: string; line_width: number};
  /** Props. */
  props?: Record<string, unknown>;
  /** Interval visibility. */
  intervals?: Record<string, {enabled: boolean}> | null;
  /** Own visibility flag. */
  visible: boolean;
  /** Schema version. */
  schema_version: number;
}

/**
 * Reads the stored DEMO BTCUSD drawings.
 * @param page Page.
 * @return Drawings in saved order.
 */
async function saved(page: Page): Promise<Saved[]> {
  return page.evaluate(key => {
    const raw = localStorage.getItem(key);
    // The drawing collection's saved shape.
    return raw ? (JSON.parse(raw) as {drawings: Saved[]}).drawings : [];
  }, BTC_DRAWINGS_KEY);
}

/**
 * Arms a tool by its exact id from its toolbar group.
 * @param page Page.
 * @param group Toolbar group.
 * @param toolId Tool id.
 */
async function arm(page: Page, group: string, toolId: string): Promise<void> {
  await page.getByTestId(`tool-group-${group}`).click();
  await page.getByTestId(`tool-option-${toolId}`).click();
}

test('selects several drawings, moves them together and undoes the move', async ({
  page,
}) => {
  await openTerminal(page);
  await arm(page, 'lines', 'reference.horizontal-line');
  await clickChart(page, 0.5, 0.3);
  await arm(page, 'lines', 'reference.horizontal-line');
  await clickChart(page, 0.5, 0.6);
  await expect.poll(async () => (await saved(page)).length).toBe(2);
  const before = (await saved(page)).map(d => d.anchors[0]?.price);

  // Ctrl+click adds the first line to the second one's selection.
  const box = await firstCanvas(page).boundingBox();
  if (!box) throw new Error('chart canvas not visible');
  await page.keyboard.down('Control');
  await page.mouse.click(box.x + box.width * 0.7, box.y + box.height * 0.3);
  await page.keyboard.up('Control');
  await expect(page.getByTestId('drawing-group-count')).toHaveText(
    '2 drawings'
  );

  // Dragging one moves both.
  await dragOnChart(page, [0.7, 0.3], [0.7, 0.4]);
  await expect
    .poll(async () => (await saved(page)).map(d => d.anchors[0]?.price))
    .not.toEqual(before);
  const moved = (await saved(page)).map(d => Number(d.anchors[0]?.price));
  expect(moved[0]).toBeLessThan(Number(before[0]));
  expect(moved[1]).toBeLessThan(Number(before[1]));

  // One undo puts both back.
  await page.keyboard.press('Control+z');
  await expect
    .poll(async () => (await saved(page)).map(d => d.anchors[0]?.price))
    .toEqual(before);

  // Hide-all is a mode: the drawings keep their own visibility.
  await page.getByTestId('hide-all').click();
  await expect(page.getByTestId('hide-all')).toHaveAttribute(
    'aria-pressed',
    'true'
  );
  expect((await saved(page)).every(d => d.visible)).toBe(true);
  await page.getByTestId('hide-all').click();

  // Remove all from the toolbar's trash menu, then undo.
  await page.getByTestId('remove-drawings').click();
  await page.getByTestId('remove-all-drawings').click();
  await expect.poll(() => savedTools(page)).toEqual([]);
  await page.keyboard.press('Control+z');
  await expect.poll(async () => (await saved(page)).length).toBe(2);
});

test('edits Fibonacci levels in the settings panel', async ({page}) => {
  await openTerminal(page);
  await arm(page, 'fibonacci', 'reference.fib-retracement');
  await dragOnChart(page, [0.3, 0.6], [0.6, 0.3]);
  await expect
    .poll(() => savedTools(page))
    .toEqual(['reference.fib-retracement']);
  await page.getByTestId('drawing-settings').click();
  const rows = page.getByTestId('drawing-level');
  const count = await rows.count();
  expect(count).toBeGreaterThan(3);
  await rows.first().getByRole('checkbox').uncheck();
  await page.getByTestId('drawing-level-add').click();
  await page.getByTestId('drawing-settings-apply').click();
  await expect
    .poll(async () => {
      const style = (await saved(page))[0]?.props?.reference_style as
        {levels?: Array<{visible: boolean}>} | undefined;
      return [style?.levels?.length, style?.levels?.[0]?.visible];
    })
    .toEqual([count + 1, false]);
});

test('draws with three first-party tools that replaced reference kinds', async ({
  page,
}) => {
  await openTerminal(page);
  await arm(page, 'lines', 'cross-line');
  await clickChart(page, 0.4, 0.4);
  await arm(page, 'annotation', 'callout');
  await dragOnChart(page, [0.5, 0.5], [0.6, 0.35]);
  await arm(page, 'measure', 'date-range');
  await dragOnChart(page, [0.3, 0.6], [0.45, 0.6]);
  await expect
    .poll(() => savedTools(page))
    .toEqual(['cross-line', 'callout', 'date-range']);
  const docs = await saved(page);
  expect(docs.every(d => d.schema_version === 2)).toBe(true);
  expect(docs[1]?.props).toBeDefined();
});

test('hides a drawing on other intervals and dims it in the object tree', async ({
  page,
}) => {
  await openTerminal(page);
  await arm(page, 'lines', 'reference.trend-line');
  await dragOnChart(page, [0.3, 0.6], [0.6, 0.35]);
  await expect.poll(() => savedTools(page)).toEqual(['reference.trend-line']);
  await page.getByTestId('drawing-visibility').click();
  await page.getByTestId('visibility-only').click();
  await page.getByTestId('drawing-settings-apply').click();
  await expect
    .poll(async () => {
      const intervals = (await saved(page))[0]?.intervals ?? {};
      return Object.values(intervals).filter(range => range.enabled).length;
    })
    .toBe(1);
  await openPanel(page, 'Objects');
  const row = page.getByTestId('object-reference.trend-line');
  await expect(row).not.toHaveAttribute('data-dimmed', 'true');
  await pickTimeframe(page, '1h');
  await expect(row).toHaveAttribute('data-dimmed', 'true');
});

test('saves a template and applies it to another drawing', async ({page}) => {
  await openTerminal(page);
  await arm(page, 'lines', 'reference.trend-line');
  await dragOnChart(page, [0.2, 0.6], [0.4, 0.4]);
  const style = page.getByTestId('drawing-style-bar');
  await style.getByLabel('Line width').selectOption('4');
  await page.getByTestId('drawing-templates').click();
  await page.getByTestId('drawing-template-name').fill('Wide');
  await page.getByTestId('drawing-template-save').click();

  await arm(page, 'lines', 'reference.trend-line');
  await dragOnChart(page, [0.5, 0.55], [0.7, 0.35]);
  await expect.poll(async () => (await saved(page)).length).toBe(2);
  expect((await saved(page))[1]?.style.line_width).not.toBe(4);
  await page.getByTestId('drawing-templates').click();
  await page.getByTestId('drawing-template-Wide').click();
  await expect
    .poll(async () => (await saved(page))[1]?.style.line_width)
    .toBe(4);
});
