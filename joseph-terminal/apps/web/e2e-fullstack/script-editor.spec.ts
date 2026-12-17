/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The script editor against the real Market service: the
 * engine's validation diagnostics mark the right line, Ctrl/Cmd+S saves a
 * version and Ctrl/Cmd+Enter saves again and runs it. The run endpoint is
 * answered by the test with a script error (diagnostic and printed output),
 * so the run path needs no Docker runner; everything else is the engine's.
 */

import {expect, type Page} from '@playwright/test';
import {test} from './fixtures';
import {API} from '../playwright.fullstack.config';

/** Market-engine origin the web build talks to. */
const MARKET = API.NEXT_PUBLIC_MARKET_API_URL;

/** A source whose line 5 does not parse. */
const BROKEN = [
  'from joseph_script import Indicator',
  '',
  '',
  'class Doubled(Indicator):',
  '    def on_bar(self, ctx) oops',
  "        ctx.plot('Doubled', ctx.bar['close'] * 2)",
  '',
].join('\n');

/** The same source, fixed, with a print on line 7. */
const FIXED = [
  'from joseph_script import Indicator',
  '',
  '',
  'class Doubled(Indicator):',
  '    def on_bar(self, ctx):',
  "        ctx.plot('Doubled', ctx.bar['close'] * 2)",
  "        print('bar', ctx.bar_index)",
  '',
].join('\n');

/**
 * Replaces the code view's text without auto-indent or bracket closing.
 * @param page Page.
 * @param text New text.
 */
async function setSource(page: Page, text: string): Promise<void> {
  const code = page.getByRole('textbox', {name: 'Python source'});
  await code.click();
  await page.keyboard.press('ControlOrMeta+a');
  await page.keyboard.press('Delete');
  await page.keyboard.insertText(text);
}

test('engine diagnostics mark the line; save and run keys reach the engine', async ({
  page,
}) => {
  // The isolated runner is off in this suite: report it as on, and answer
  // the run with the error body a failing script produces.
  await page.route(
    url => url.origin === MARKET && url.pathname === '/v1/scripts',
    async route => {
      if (route.request().method() !== 'GET') return route.fallback();
      const response = await route.fetch();
      const body = (await response.json()) as Record<string, unknown>;
      return route.fulfill({response, json: {...body, runtime_enabled: true}});
    }
  );
  await page.route(`${MARKET}/v1/scripts/*/run`, route =>
    route.fulfill({
      status: 422,
      json: {
        code: 'VALIDATION_FAILED',
        message: 'ZeroDivisionError: division by zero',
        trace_id: 'test',
        retryable: false,
        field_errors: [],
        source_status: null,
        diagnostics: [
          {
            severity: 'error',
            message: 'ZeroDivisionError: division by zero',
            line: 7,
            column: 9,
            end_line: 7,
            end_column: 36,
            code: 'ZeroDivisionError',
          },
        ],
        console: {lines: ['bar 0', 'bar 1'], truncated: false},
      },
    })
  );
  await page.goto('/');
  await page.getByRole('tab', {name: 'Script editor', exact: true}).click();
  const editor = page.getByRole('region', {name: 'Python scripts'});
  await editor
    .getByRole('button', {name: 'New indicator', exact: true})
    .click();
  const id = `editor-keys-${Date.now()}`;
  await editor.getByLabel('Script ID', {exact: true}).fill(id);
  const code = editor.getByRole('textbox', {name: 'Python source'});

  await setSource(page, BROKEN);
  await editor.getByRole('button', {name: 'Validate', exact: true}).click();
  const problems = editor.getByRole('region', {name: 'Problems'});
  await expect(problems).toContainText('Line 5');
  await expect(
    code.locator('.cm-line').nth(4).locator('.cm-lintRange-error')
  ).toHaveCount(1);
  await expect(code.locator('.cm-line .cm-lintRange-error')).toHaveCount(1);
  await expect(editor.locator('.cm-lint-marker-error')).toHaveCount(1);

  await setSource(page, FIXED);
  const created = page.waitForRequest(
    request =>
      request.method() === 'POST' && request.url() === `${MARKET}/v1/scripts`
  );
  await page.keyboard.press('ControlOrMeta+s');
  await created;
  await expect(editor).toContainText('Saved immutable v1.');
  await expect(editor.getByTestId('save-state')).toHaveText('Saved v1');
  await expect(problems).toHaveCount(0);

  await page.keyboard.press('ControlOrMeta+End');
  await page.keyboard.insertText('# edited\n');
  await expect(editor.getByTestId('save-state')).toHaveText('Unsaved changes');
  const versioned = page.waitForRequest(
    request =>
      request.method() === 'POST' &&
      request.url() === `${MARKET}/v1/scripts/${id}/versions`
  );
  const ran = page.waitForRequest(`${MARKET}/v1/scripts/${id}/run`);
  await page.keyboard.press('ControlOrMeta+Enter');
  await versioned;
  expect((await ran).postDataJSON()).toMatchObject({version: 2});
  await expect(problems).toContainText(
    'Line 7, Col 9: ZeroDivisionError: division by zero'
  );
  await expect(
    code.locator('.cm-line').nth(6).locator('.cm-lintRange-error')
  ).toHaveCount(1);
  await expect(editor.getByRole('region', {name: 'Console'})).toContainText(
    'bar 1'
  );
  await expect(editor.getByRole('alert')).toContainText('ZeroDivisionError');
});
