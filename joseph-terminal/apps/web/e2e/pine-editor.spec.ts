/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Pine authoring in the DEMO build: typing a generic study,
 * its diagnostic marked as typed and cleared by the fix, signature help
 * and hover docs, saving, putting it on the chart and changing an input in
 * its settings, and importing `.pine` files from the file picker and by
 * drag-and-drop (a collision is confirmed). DEMO keeps Pine scripts in a
 * session store and checks them from the signature table; it does not run
 * them.
 */

import {expect, test, type Locator, type Page} from '@playwright/test';
import {openTerminal} from './support';
import {openPanel} from './trading-helpers';

/** A generic study with a typo on line 4. */
const STUDY_WITH_TYPO = `//@version=6
indicator("Smoothed close", overlay = true)
length = input.int(14, "Length", minval = 1, tooltip = "Bars to smooth")
smoothed = ta.smaa(close, length)
plot(smoothed, "Smoothed")`;

/** A generic library. */
const LIBRARY = `//@version=6
//@description Generic helpers.
library("BandMath")

//@function Returns half of a value.
export half(float x) => x / 2
`;

/** A generic study importing the library. */
const BAND = `//@version=6
indicator("Half range", overlay = false)
import me/BandMath/1 as bm
plot(bm.half(high - low), "Half range")
`;

/**
 * Opens the editor and starts a Pine indicator.
 * @param page Page.
 * @return The editor region and its code text.
 */
async function newPineIndicator(
  page: Page
): Promise<{editor: Locator; code: Locator}> {
  await openTerminal(page);
  await openPanel(page, 'Python editor');
  const editor = page.getByRole('region', {name: 'Python scripts'});
  await editor
    .getByRole('combobox', {name: 'New script language'})
    .selectOption('pine');
  await editor.getByRole('button', {name: 'New indicator'}).click();
  const code = editor.getByRole('textbox', {name: 'Pine source'});
  await expect(code).toContainText('indicator("My Pine indicator"');
  return {editor, code};
}

test('a typed Pine study is checked as typed, saved and configured on the chart', async ({
  page,
}) => {
  const {editor, code} = await newPineIndicator(page);
  const status = editor.getByRole('status', {name: 'Editor status'});
  await expect(editor.getByTestId('check-state')).toHaveText('No problems');
  await code.click();
  await page.keyboard.press('ControlOrMeta+a');
  await page.keyboard.press('Delete');
  await page.keyboard.insertText(STUDY_WITH_TYPO);
  // The check marks the unknown function in the gutter, the text and the
  // problems list.
  const problems = editor.getByRole('region', {name: 'Problems'});
  await expect(problems).toContainText(
    'Error · Line 4, Col 12: Unknown function "ta.smaa". (PineCompileError)'
  );
  await expect(editor.getByTestId('check-state')).toHaveText('1 error');
  await expect(code.locator('.cm-lintRange-error')).toHaveText('ta.smaa');
  // The problem jumps to its place (the short bottom panel may hide it
  // under the footer, so the click is dispatched); the fix clears it.
  await problems.getByTestId('problem').dispatchEvent('click');
  await expect(status).toContainText('Ln 4, Col 12');
  for (let i = 0; i < 7; i++) {
    await page.keyboard.press('ArrowRight');
  }
  await page.keyboard.press('Backspace');
  await expect(editor.getByTestId('check-state')).toHaveText('No problems');
  await expect(problems).toHaveCount(0);
  // Inside the call, signature help names the argument.
  await page.keyboard.press('ArrowRight');
  await page.keyboard.press('ArrowRight');
  const signature = page.getByTestId('pine-signature');
  await expect(signature).toContainText('ta.sma(source: series int/float');
  await expect(signature.locator('.cm-pine-signature__active')).toHaveText(
    'source: series int/float'
  );
  // Hover docs come from the signature table.
  await code
    .locator('span', {hasText: /^close$/})
    .first()
    .hover();
  await expect(page.getByTestId('pine-doc')).toContainText(
    'close: series float'
  );
  await expect(editor.getByLabel('Name')).toHaveValue('Smoothed close');
  await page.keyboard.press('ControlOrMeta+s');
  await expect(editor.getByTestId('save-state')).toHaveText('Saved v1');
  await page.keyboard.press('ControlOrMeta+Enter');
  await expect(editor).toContainText('Saved v1 and put it on the chart.');
  const legend = page.getByTestId('legend-my-pine-indicator');
  await expect(legend).toBeVisible();
  await page.getByTestId('indicator-settings-my-pine-indicator').click();
  const dialog = page.getByTestId('indicator-settings');
  const length = dialog.getByLabel('Length');
  await expect(length).toHaveValue('14');
  await expect(dialog.getByRole('img', {name: 'Bars to smooth'})).toBeVisible();
  await length.fill('0');
  await dialog.getByTestId('indicator-settings-save').click();
  await expect(dialog.getByText('At least 1')).toBeVisible();
  await length.fill('21');
  await dialog.getByTestId('indicator-settings-save').click();
  await expect(dialog).toHaveCount(0);
  await page.getByTestId('indicator-settings-my-pine-indicator').click();
  await expect(
    page.getByTestId('indicator-settings').getByLabel('Length')
  ).toHaveValue('21');
});

test('.pine files import from the picker and by drop, libraries first', async ({
  page,
}) => {
  await openTerminal(page);
  await openPanel(page, 'Python editor');
  const editor = page.getByRole('region', {name: 'Python scripts'});
  await editor.getByTestId('pine-import-input').setInputFiles([
    {
      name: 'Half_Range.pine',
      mimeType: 'text/plain',
      buffer: Buffer.from(BAND),
    },
    {
      name: 'band_math.pine',
      mimeType: 'text/plain',
      buffer: Buffer.from(LIBRARY),
    },
  ]);
  const report = editor.getByRole('region', {name: 'Import report'});
  await expect(report).toContainText('band_math.pine: created · bandmath v1');
  await expect(report).toContainText(
    'Half_Range.pine: created · half-range v1'
  );
  await expect(editor).toContainText('Imported 2 of 2 scripts.');
  // The study opened in a Pine tab, checked against the saved library.
  const code = editor.getByRole('textbox', {name: 'Pine source'});
  await expect(code).toContainText('import me/BandMath/1 as bm');
  await expect(editor.getByTestId('check-state')).toHaveText('No problems');
  await expect(
    editor.getByRole('combobox', {name: /My scripts/})
  ).toContainText('Half range · indicator · v1');
  // Dropping a file for an existing script asks before adding a version.
  page.once('dialog', dialog => {
    expect(dialog.message()).toContain('half-range');
    void dialog.accept();
  });
  const transfer = await page.evaluateHandle(
    source => {
      const data = new DataTransfer();
      data.items.add(new File([source], 'half_range.pine'));
      return data;
    },
    BAND.replace('high - low', 'math.abs(high - low)')
  );
  await editor.dispatchEvent('dragover', {dataTransfer: transfer});
  await editor.dispatchEvent('drop', {dataTransfer: transfer});
  await expect(report).toContainText(
    'half_range.pine: updated · half-range v2'
  );
  await expect(code).toContainText('math.abs(high - low)');
});
