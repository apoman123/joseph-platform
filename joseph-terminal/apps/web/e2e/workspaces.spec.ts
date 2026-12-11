/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Browser coverage of the workspace row (new, switch,
 * rename, duplicate, reorder, close, reopen, saved across a reload, only
 * the shown workspace's charts mounted), the keymap actions wired for it
 * and the chart's contextual keys, and the eraser, measure and zoom
 * pointer modes.
 */

import {expect, test, type Page} from '@playwright/test';
import AxeBuilder from '@axe-core/playwright';
import {
  armTool,
  clickChart,
  dragOnChart,
  firstCanvas,
  openTerminal,
  pickTimeframe,
  savedTools,
} from './support';

/** Storage key of the browser's workspace set. */
const SET_KEY = 'joseph.workspace-set.v1';

/**
 * Returns the workspace tab list.
 * @param page Page.
 * @return Locator.
 */
function workspaceTabs(page: Page) {
  return page.getByRole('tablist', {name: 'Workspaces'}).getByRole('tab');
}

/**
 * Reads the names of the saved workspaces, in tab order.
 * @param page Page.
 * @return Names; empty before the first save.
 */
async function savedNames(page: Page): Promise<string[]> {
  return page.evaluate(key => {
    const raw = localStorage.getItem(key);
    if (!raw) return [];
    // The saved shape of `WorkspaceSetRepository`; only names are read.
    return (
      JSON.parse(raw) as {set: {workspaces: Array<{name: string}>}}
    ).set.workspaces.map(w => w.name);
  }, SET_KEY);
}

/**
 * Reads the saved visible range of the shown workspace's active chart.
 * @param page Page.
 * @return Range in UTC ms, or null when none is saved.
 */
async function savedRange(
  page: Page
): Promise<{from: number; to: number} | null> {
  return page.evaluate(key => {
    const raw = localStorage.getItem(key);
    if (!raw) return null;
    // The saved shape of `WorkspaceSetRepository`; only the range is read.
    const {set} = JSON.parse(raw) as {
      set: {
        active_workspace_id: string;
        workspaces: Array<{
          workspace_id: string;
          active_chart_id: string;
          charts: Array<{
            chart_id: string;
            visible_range: {from_ms: number; to_ms: number} | null;
          }>;
        }>;
      };
    };
    const shown = set.workspaces.find(
      w => w.workspace_id === set.active_workspace_id
    );
    const chart = shown?.charts.find(c => c.chart_id === shown.active_chart_id);
    const range = chart?.visible_range;
    return range ? {from: range.from_ms, to: range.to_ms} : null;
  }, SET_KEY);
}

/**
 * Moves keyboard focus off any control, as after a click on the chart.
 * @param page Page.
 */
async function blurControls(page: Page): Promise<void> {
  await page.evaluate(() => {
    if (document.activeElement instanceof HTMLElement) {
      document.activeElement.blur();
    }
  });
}

test.describe('workspaces', () => {
  test('opens, switches and keeps its own charts per workspace', async ({
    page,
  }) => {
    await openTerminal(page);
    const tabs = workspaceTabs(page);
    const panes = page.locator('[data-testid^="chart-pane-"]');
    await expect(tabs).toHaveCount(1);
    await expect(tabs.first()).toHaveText('My workspace');
    // Workspace 1: four charts.
    await clickChart(page, 0.5, 0.5);
    await page.keyboard.press('Alt+Shift+4');
    await expect(panes).toHaveCount(4);
    // New workspace (the button), then another (Ctrl+Alt+N, the Web
    // alternative of Ctrl+T).
    await page.getByRole('button', {name: 'New workspace'}).click();
    await expect(tabs).toHaveCount(2);
    await expect(tabs.nth(1)).toHaveAttribute('aria-selected', 'true');
    await expect(tabs.nth(1)).toHaveText('Workspace 1');
    // Only the shown workspace's charts mount.
    await expect(panes).toHaveCount(1);
    await pickTimeframe(page, '1h');
    await blurControls(page);
    await page.keyboard.press('Control+Alt+n');
    await expect(tabs).toHaveCount(3);
    await expect(tabs.nth(2)).toHaveText('Workspace 2');
    // Alt+digit goes to a workspace; each keeps its charts.
    await page.keyboard.press('Alt+1');
    await expect(tabs.first()).toHaveAttribute('aria-selected', 'true');
    await expect(panes).toHaveCount(4);
    await page.keyboard.press('Alt+2');
    await expect(panes).toHaveCount(1);
    await expect(
      page.getByRole('tablist', {name: 'Chart tabs'}).getByRole('tab')
    ).toHaveText(/· 1h$/);
    // Next and previous workspace (Alt+Shift+PageDown / PageUp).
    await page.keyboard.press('Alt+Shift+PageDown');
    await expect(tabs.nth(2)).toHaveAttribute('aria-selected', 'true');
    await page.keyboard.press('Alt+Shift+PageDown');
    await expect(tabs.first()).toHaveAttribute('aria-selected', 'true');
    await page.keyboard.press('Alt+Shift+PageUp');
    await expect(tabs.nth(2)).toHaveAttribute('aria-selected', 'true');
    // A click shows a workspace too.
    await tabs.nth(1).click();
    await expect(tabs.nth(1)).toHaveAttribute('aria-selected', 'true');
    const accessibility = await new AxeBuilder({page})
      .include('[data-testid="workspace-bar"]')
      .analyze();
    expect(
      accessibility.violations.filter(
        item => item.impact === 'serious' || item.impact === 'critical'
      )
    ).toEqual([]);
    await page.screenshot({path: 'test-results/workspaces-row.png'});
  });

  test('renames, duplicates, reorders, closes, reopens and survives a reload', async ({
    page,
  }) => {
    await openTerminal(page);
    const tabs = workspaceTabs(page);
    // Rename by double-click.
    await tabs.first().dblclick();
    const field = page.getByRole('textbox', {name: 'Workspace name'});
    await field.fill('Crypto');
    await field.press('Enter');
    await expect(tabs.first()).toHaveText('Crypto');
    // Duplicate from the context menu: right after the source, shown.
    await tabs.first().click({button: 'right'});
    await page.getByRole('menuitem', {name: 'Duplicate'}).click();
    await expect(tabs).toHaveText(['Crypto', 'Crypto copy']);
    await expect(tabs.nth(1)).toHaveAttribute('aria-selected', 'true');
    // Rename with F2.
    await tabs.nth(1).press('F2');
    await field.fill('Stocks');
    await field.press('Enter');
    await expect(tabs).toHaveText(['Crypto', 'Stocks']);
    // Reorder by drag.
    await tabs.nth(1).dragTo(tabs.first());
    await expect(tabs).toHaveText(['Stocks', 'Crypto']);
    await expect(tabs.first()).toHaveAttribute('aria-selected', 'true');
    // Saved in the browser; a reload restores names, order and the shown one.
    await expect.poll(() => savedNames(page)).toEqual(['Stocks', 'Crypto']);
    await page.reload();
    await expect(page.locator('.terminal[data-ready="true"]')).toBeVisible();
    await expect(tabs).toHaveText(['Stocks', 'Crypto']);
    await expect(tabs.first()).toHaveAttribute('aria-selected', 'true');
    // Close with a middle click, the close button and Ctrl+Alt+X; the last
    // one stays.
    await tabs.first().click({button: 'middle'});
    await expect(tabs).toHaveText(['Crypto']);
    await expect(
      page.getByRole('button', {name: 'Close workspace Crypto'})
    ).toBeDisabled();
    // Reopen (Ctrl+Alt+Shift+T): back where it was.
    await blurControls(page);
    await page.keyboard.press('Control+Alt+Shift+t');
    await expect(tabs).toHaveText(['Stocks', 'Crypto']);
    await expect(tabs.first()).toHaveAttribute('aria-selected', 'true');
    await page
      .getByRole('button', {name: 'Close workspace Crypto', exact: true})
      .click();
    await expect(tabs).toHaveText(['Stocks']);
    await page.getByRole('button', {name: 'New workspace'}).click();
    await expect(tabs).toHaveCount(2);
    await blurControls(page);
    await page.keyboard.press('Control+Alt+x');
    await expect(tabs).toHaveText(['Stocks']);
    // Close others from the context menu, then reopen from it.
    await page.getByRole('button', {name: 'New workspace'}).click();
    await tabs.first().click({button: 'right'});
    await page.getByRole('menuitem', {name: 'Close others'}).click();
    await expect(tabs).toHaveText(['Stocks']);
    await tabs.first().click({button: 'right'});
    await page.getByRole('menuitem', {name: 'Reopen closed workspace'}).click();
    await expect(tabs).toHaveCount(2);
  });

  test('shares drawings between workspaces that chart an instrument', async ({
    page,
  }) => {
    await openTerminal(page);
    await armTool(page, 'lines', 'trend-line');
    await dragOnChart(page, [0.3, 0.4], [0.6, 0.5]);
    await expect.poll(() => savedTools(page)).toEqual(['reference.trend-line']);
    await page.getByRole('button', {name: 'New workspace'}).click();
    // The new workspace's chart lists the drawing in the remove menu.
    await page.getByTestId('remove-drawings').click();
    await expect(page.getByTestId('remove-all-drawings')).toHaveText(
      'Remove 1 drawing'
    );
  });
});

test.describe('keymap actions', () => {
  test('creates an alert, toggles full screen, auto scale and maximize', async ({
    page,
  }) => {
    await openTerminal(page);
    await blurControls(page);
    // Alt+A: the alert manager with a new alert's dialog.
    await page.keyboard.press('Alt+a');
    const alert = page.getByRole('dialog', {name: 'Create alert'});
    await expect(alert).toBeVisible();
    await alert.getByRole('button', {name: 'Cancel'}).click();
    await expect(alert).toHaveCount(0);
    // Shift+F: full screen, and back.
    await blurControls(page);
    await page.keyboard.press('Shift+f');
    await expect
      .poll(() => page.evaluate(() => document.fullscreenElement !== null))
      .toBe(true);
    await page.keyboard.press('Shift+f');
    await expect
      .poll(() => page.evaluate(() => document.fullscreenElement !== null))
      .toBe(false);
    // Alt+U: automatic price scale off and on.
    await page.keyboard.press('Alt+u');
    await expect(page.getByText('Auto scale off')).toBeVisible();
    await page.keyboard.press('Alt+u');
    await expect(page.getByText('Auto scale on')).toBeVisible();
    // Alt+Enter: the active chart alone, then all four again.
    const panes = page.locator('[data-testid^="chart-pane-"]');
    await page.keyboard.press('Alt+Shift+4');
    await expect(panes).toHaveCount(4);
    await page.keyboard.press('Alt+Enter');
    await expect(panes).toHaveCount(1);
    await expect(page.getByTestId('chart-grid')).toHaveAttribute(
      'data-maximized',
      /.+/
    );
    await page.keyboard.press('Alt+Enter');
    await expect(panes).toHaveCount(4);
  });

  test('arms the tool the toolbar shows and the pointer modes', async ({
    page,
  }) => {
    await openTerminal(page);
    await blurControls(page);
    await page.keyboard.press('Alt+t');
    await expect(page.getByTestId('tool-group-lines')).toHaveAttribute(
      'aria-pressed',
      'true'
    );
    await dragOnChart(page, [0.3, 0.4], [0.6, 0.5]);
    await expect.poll(() => savedTools(page)).toEqual(['reference.trend-line']);
    for (const [key, mode] of [
      ['Alt+Shift+e', 'eraser'],
      ['Alt+Shift+m', 'measure'],
      ['Alt+Shift+z', 'zoom'],
    ] as const) {
      await page.keyboard.press(key);
      await expect(page.getByTestId(`tool-${mode}`)).toHaveAttribute(
        'aria-pressed',
        'true'
      );
    }
    await page.keyboard.press('Escape');
    await expect(page.getByRole('button', {name: 'Pointer'})).toHaveAttribute(
      'aria-pressed',
      'true'
    );
  });

  test('types an interval, opens indicators with a slash, steps bars', async ({
    page,
  }) => {
    await openTerminal(page);
    const chartTab = page
      .getByRole('tablist', {name: 'Chart tabs'})
      .getByRole('tab')
      .first();
    await expect(chartTab).toHaveText(/· 5m$/);
    await blurControls(page);
    // A digit opens the prompt with it; typing goes on there.
    await page.keyboard.press('1');
    const prompt = page.getByRole('dialog', {name: 'Change interval'});
    await expect(prompt).toBeVisible();
    await page.keyboard.type('5');
    await expect(prompt.getByRole('status')).toHaveText('Press Enter for 15m');
    await page.keyboard.press('Enter');
    await expect(prompt).toHaveCount(0);
    await expect(chartTab).toHaveText(/· 15m$/);
    await blurControls(page);
    await page.keyboard.press('4');
    await page.keyboard.type('h');
    await page.keyboard.press('Enter');
    await expect(chartTab).toHaveText(/· 4h$/);
    await blurControls(page);
    await page.keyboard.press('1');
    await page.getByRole('textbox', {name: 'Change interval'}).fill('D');
    await page.keyboard.press('Enter');
    await expect(chartTab).toHaveText(/· 1d$/);
    // Escape closes the prompt without a change.
    await blurControls(page);
    await page.keyboard.press('3');
    await page.keyboard.press('Escape');
    await expect(prompt).toHaveCount(0);
    await expect(chartTab).toHaveText(/· 1d$/);
    // Slash opens the indicators.
    await blurControls(page);
    await page.keyboard.press('/');
    const indicators = page.getByRole('dialog', {
      name: 'Indicators',
      exact: true,
    });
    await expect(indicators).toBeVisible();
    await page.keyboard.press('Escape');
    await expect(indicators).toHaveCount(0);
    // Arrows step one bar: zoom in first so the view can move.
    await page.keyboard.press('Alt+Shift+z');
    await dragOnChart(page, [0.3, 0.5], [0.6, 0.5]);
    await expect.poll(() => savedRange(page)).not.toBeNull();
    // The zoom can save its range more than once; wait until it settles
    // so the step is measured from the final view.
    let settled = JSON.stringify(await savedRange(page));
    await expect
      .poll(async () => {
        const now = JSON.stringify(await savedRange(page));
        const same = now === settled;
        settled = now;
        return same;
      })
      .toBe(true);
    const before = await savedRange(page);
    await blurControls(page);
    await page.keyboard.press('ArrowLeft');
    await page.keyboard.press('ArrowLeft');
    await expect
      .poll(async () => (await savedRange(page))?.from ?? 0)
      .toBeLessThan(before?.from ?? 0);
    const moved = await savedRange(page);
    await page.keyboard.press('ArrowRight');
    await expect
      .poll(async () => (await savedRange(page))?.from ?? 0)
      .toBeGreaterThan(moved?.from ?? 0);
  });
});

test.describe('pointer modes', () => {
  test('erases each drawing clicked and stays armed', async ({page}) => {
    await openTerminal(page);
    await armTool(page, 'lines', 'trend-line');
    await dragOnChart(page, [0.3, 0.4], [0.6, 0.5]);
    await armTool(page, 'lines', 'horizontal-line');
    await clickChart(page, 0.5, 0.25);
    await expect
      .poll(() => savedTools(page))
      .toEqual(['reference.trend-line', 'reference.horizontal-line']);
    await page.getByTestId('tool-eraser').click();
    await clickChart(page, 0.45, 0.45);
    await expect
      .poll(() => savedTools(page))
      .toEqual(['reference.horizontal-line']);
    await expect(page.getByTestId('tool-eraser')).toHaveAttribute(
      'aria-pressed',
      'true'
    );
    await clickChart(page, 0.7, 0.25);
    await expect.poll(() => savedTools(page)).toEqual([]);
    // Undo brings the last one back.
    await page.getByTestId('undo').click();
    await expect
      .poll(() => savedTools(page))
      .toEqual(['reference.horizontal-line']);
  });

  test('measures with the tool and with Shift+drag, saving nothing', async ({
    page,
  }) => {
    await openTerminal(page);
    const readout = page.getByTestId('measure-readout');
    await page.getByTestId('tool-measure').click();
    await dragOnChart(page, [0.3, 0.6], [0.6, 0.3]);
    await expect(readout).toBeVisible();
    await expect(readout).toContainText(/bars, /);
    await expect(readout).toHaveAttribute('data-direction', 'up');
    await page.screenshot({path: 'test-results/measure.png'});
    // The next press clears it and returns to the pointer.
    await clickChart(page, 0.8, 0.8);
    await expect(readout).toHaveCount(0);
    await expect(page.getByTestId('tool-measure')).toHaveAttribute(
      'aria-pressed',
      'false'
    );
    // Shift+drag with the pointer measures too.
    await page.keyboard.down('Shift');
    await dragOnChart(page, [0.3, 0.3], [0.6, 0.6]);
    await page.keyboard.up('Shift');
    await expect(readout).toHaveAttribute('data-direction', 'down');
    await expect(readout).toContainText('−');
    await clickChart(page, 0.8, 0.8);
    await expect(readout).toHaveCount(0);
    expect(await savedTools(page)).toEqual([]);
  });

  test('zooms into a dragged range, then returns to the pointer', async ({
    page,
  }) => {
    await openTerminal(page);
    await page.getByTestId('tool-zoom').click();
    await expect(page.getByTestId('tool-zoom')).toHaveAttribute(
      'aria-pressed',
      'true'
    );
    await dragOnChart(page, [0.4, 0.5], [0.6, 0.5]);
    await expect(page.getByTestId('tool-zoom')).toHaveAttribute(
      'aria-pressed',
      'false'
    );
    await expect.poll(() => savedRange(page)).not.toBeNull();
    const zoomed = await savedRange(page);
    // Zooming again into half of the range narrows it further.
    await page.getByTestId('tool-zoom').click();
    await dragOnChart(page, [0.25, 0.5], [0.75, 0.5]);
    await expect
      .poll(async () => {
        const range = await savedRange(page);
        return range ? range.to - range.from : Infinity;
      })
      .toBeLessThan((zoomed?.to ?? 0) - (zoomed?.from ?? 0));
    await expect(firstCanvas(page)).toBeVisible();
  });
});
