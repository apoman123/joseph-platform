/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The script editor's code view in the DEMO build: typing,
 * highlighting, auto-indent, comment toggling, completion, the outline,
 * Pine tabs, and the keys staying inside the editor (the save key does not
 * reach the browser, global hotkeys do not fire). Saving and running Python
 * and the engine's error marks need the Market service; the full-stack
 * suite covers them. `pine-editor.spec.ts` covers Pine authoring.
 */

import {expect, test, type Locator, type Page} from '@playwright/test';
import {openTerminal} from './support';
import {openPanel} from './trading-helpers';

/**
 * Opens the script editor and returns its region and code text.
 * @param page Page.
 * @return The editor region and its CodeMirror content element.
 */
async function openEditor(
  page: Page
): Promise<{editor: Locator; code: Locator}> {
  await openTerminal(page);
  await openPanel(page, 'Python editor');
  const editor = page.getByRole('region', {name: 'Python scripts'});
  const code = editor.getByRole('textbox', {name: 'Python source'});
  await expect(code).toBeVisible();
  return {editor, code};
}

/**
 * Replaces the whole document of the focused code view.
 * @param page Page.
 * @param code CodeMirror content element.
 * @param text New text, typed key by key.
 */
async function replaceText(
  page: Page,
  code: Locator,
  text: string
): Promise<void> {
  await code.click();
  await page.keyboard.press('ControlOrMeta+a');
  await page.keyboard.press('Delete');
  await page.keyboard.type(text);
}

test('typing highlights Python and auto-indents', async ({page}) => {
  const {editor, code} = await openEditor(page);
  await expect(code).toContainText('class MyIndicator(Indicator)');
  // The keyword sits in its own highlighted span with the theme's color.
  const keyword = code.locator('span', {hasText: /^class$/}).first();
  await expect(keyword).toBeVisible();
  const colors = await keyword.evaluate(element => ({
    keyword: getComputedStyle(element).color,
    text: getComputedStyle(element.closest('.cm-line') ?? element).color,
  }));
  expect(colors.keyword).not.toBe(colors.text);
  await replaceText(page, code, 'def f(x):\nreturn x');
  // Enter after the colon indented the next line by four spaces.
  await expect(code.locator('.cm-line').nth(1)).toHaveText('    return x');
  await expect(
    editor.getByRole('status', {name: 'Editor status'})
  ).toContainText('Ln 2, Col 13');
  await expect(
    editor.getByRole('navigation', {name: 'Outline'}).getByRole('button', {
      name: /f$/,
    })
  ).toBeVisible();
});

test('the comment key toggles # and completion offers ctx members', async ({
  page,
}) => {
  const {code} = await openEditor(page);
  await replaceText(page, code, 'x = 1');
  await page.keyboard.press('ControlOrMeta+/');
  await expect(code.locator('.cm-line').first()).toHaveText('# x = 1');
  await page.keyboard.press('ControlOrMeta+/');
  await expect(code.locator('.cm-line').first()).toHaveText('x = 1');
  await page.keyboard.press('End');
  await page.keyboard.type('\nctx.pl');
  const options = page.locator('.cm-tooltip-autocomplete');
  await expect(options).toContainText('plot');
  // CodeMirror ignores Enter for a moment after the list opens, so a key
  // typed just before it appeared does not pick an option.
  await page.waitForTimeout(250);
  await page.keyboard.press('Enter');
  await expect(code.locator('.cm-line').nth(1)).toHaveText('ctx.plot');
});

test('keys stay in the editor: save asks for the engine, letters type', async ({
  page,
}) => {
  const {editor, code} = await openEditor(page);
  await code.click();
  await page.keyboard.press('ControlOrMeta+s');
  await expect(editor).toContainText(
    'Connect the market engine to save scripts.'
  );
  await page.keyboard.press('ControlOrMeta+Enter');
  await expect(editor).toContainText(
    'Connect the market engine to save or execute scripts.'
  );
  // A letter on the chart opens symbol search; in the editor it types.
  await page.keyboard.type('q');
  await expect(
    page.getByRole('textbox', {name: 'Search instruments'})
  ).toHaveCount(0);
  await expect(code).toContainText('q');
});

test('Pine tabs highlight, indent and complete the built-ins', async ({
  page,
}) => {
  const {editor} = await openEditor(page);
  await editor
    .getByRole('combobox', {name: 'New script language'})
    .selectOption('pine');
  await editor.getByRole('button', {name: 'New indicator'}).click();
  const tabs = editor.getByRole('tablist', {name: 'Open scripts'});
  await expect(tabs.getByRole('tab')).toHaveCount(2);
  await expect(
    tabs.getByRole('tab', {name: /My Pine indicator \(Pine\)/})
  ).toHaveAttribute('aria-selected', 'true');
  const code = editor.getByRole('textbox', {name: 'Pine source'});
  await expect(code).toContainText('indicator("My Pine indicator"');
  await expect(editor.getByTestId('pine-note')).toBeVisible();
  const builtin = code.locator('span', {hasText: /^ta\.sma$/}).first();
  await expect(builtin).toBeVisible();
  await replaceText(page, code, 'double(x) =>\nx * 2');
  await expect(code.locator('.cm-line').nth(1)).toHaveText('    x * 2');
  await page.keyboard.press('ControlOrMeta+/');
  await expect(code.locator('.cm-line').nth(1)).toHaveText('    // x * 2');
  await page.keyboard.press('End');
  await page.keyboard.type('\nta.cross');
  await expect(page.locator('.cm-tooltip-autocomplete')).toContainText(
    'crossover'
  );
  await expect(
    editor.getByRole('status', {name: 'Editor status'})
  ).toContainText('Pine Script v6');
  // The Python tab kept its own text.
  await tabs.getByRole('tab', {name: /My indicator/}).click();
  await expect(
    editor.getByRole('textbox', {name: 'Python source'})
  ).toContainText('class MyIndicator(Indicator)');
});
