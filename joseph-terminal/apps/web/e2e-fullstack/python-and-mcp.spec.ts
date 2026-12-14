/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/** @fileoverview Real Python studies, heatmap tabs and automatic MCP control. */

import type {ScriptBatchFrame} from '@joseph/contracts';
import {mkdir, writeFile} from 'node:fs/promises';
import {join} from 'node:path';
import {expect} from '@playwright/test';
import {test} from './fixtures';
import {API, TOKEN} from '../playwright.fullstack.config';

/** Ordinary test-user authentication; never an external notification recipient. */
const AUTH = {Authorization: `Bearer ${TOKEN}`};
/** Market-engine origin the web build talks to. */
const MARKET = API.NEXT_PUBLIC_MARKET_API_URL;

test('new heatmap tab loads the engine catalogue and snapshot honestly', async ({
  page,
  request,
}) => {
  const api = await request.get(`${MARKET}/v1/heatmap`, {
    headers: AUTH,
    params: {type: 'crypto'},
  });
  expect(api.status()).toBe(200);
  const body = (await api.json()) as {
    type: string;
    tiles: unknown[];
    size_metrics: Array<{id: string}>;
  };
  expect(body.type).toBe('crypto');
  expect(Array.isArray(body.tiles)).toBe(true);
  expect(body.size_metrics.map(row => row.id)).toContain('market_cap');
  await page.goto('/');
  await page.getByRole('button', {name: 'Add chart tab'}).click();
  await page.getByRole('button', {name: 'Heatmap', exact: true}).click();
  const heatmap = page.getByRole('region', {name: 'Heatmap'});
  await expect(heatmap.getByLabel('Data set')).toBeVisible();
  await expect(heatmap.getByRole('option', {name: /^S&P 500/})).toHaveCount(1);
  // Either real tiles or an explicit empty/unavailable state, never a hang.
  await expect(
    heatmap
      .getByRole('group', {name: /tiles$/})
      .getByRole('button', {name: /,/})
      .first()
      .or(
        heatmap
          .getByRole('status')
          .filter({hasText: /No symbols?|unavailable|error/i})
          .first()
      )
  ).toBeVisible({timeout: 30_000});
  await page.reload();
  await expect(
    page.getByRole('tab', {name: 'Heatmap', exact: true})
  ).toHaveAttribute('aria-selected', 'true');
});

test('Python editor saves, executes and attaches a real isolated indicator', async ({
  page,
}) => {
  test.skip(
    process.env.JOSEPH_SCRIPT_TESTS !== '1',
    'Build the isolated runner and enable JOSEPH_SCRIPT_TESTS=1'
  );
  await page.goto('/');
  await page.getByTestId('instrument-selector').click();
  await page.getByRole('textbox', {name: 'Search instruments'}).fill('BTCUSD');
  await page.getByTestId('instrument-option-mock:perp:BTCUSD').click();
  await page.getByRole('tab', {name: 'Python editor', exact: true}).click();
  const editor = page.getByRole('region', {name: 'Python scripts'});
  await editor
    .getByRole('button', {name: 'New indicator', exact: true})
    .click();
  await editor
    .getByLabel('Script ID', {exact: true})
    .fill(`browser-study-${Date.now()}`);
  await editor.getByLabel('Name', {exact: true}).fill('Browser Python average');
  await editor.getByRole('button', {name: 'Save version', exact: true}).click();
  await expect(editor).toContainText('Saved immutable v1.');
  await editor
    .getByRole('button', {name: 'Preview on closed bars', exact: true})
    .click();
  await expect(
    editor.getByRole('region', {name: 'Python execution report'})
  ).toContainText('DEMO');
  await editor.getByRole('button', {name: 'Add to chart', exact: true}).click();
  const legend = page.getByLabel('Active indicators');
  await expect(legend).toContainText('Browser Python average · v1');
  await legend
    .getByRole('button', {name: 'Hide Browser Python average'})
    .click();
  await expect(
    legend.getByRole('button', {name: 'Show Browser Python average'})
  ).toBeVisible();
  await legend
    .getByRole('button', {name: 'Show Browser Python average'})
    .click();
  await legend
    .getByRole('button', {name: 'Browser Python average settings'})
    .click();
  const settings = page.getByTestId('indicator-settings');
  await settings.getByLabel('length').fill('12');
  await settings.getByTestId('indicator-settings-save').click();
  await legend
    .getByRole('button', {name: 'Browser Python average source'})
    .click();
  await expect(
    editor.getByRole('textbox', {name: 'Python source'})
  ).toContainText('class MyIndicator(Indicator)');
  await legend
    .getByRole('button', {name: 'Remove Browser Python average'})
    .click();
  await expect(legend).not.toContainText('Browser Python average');
});

test('Import brings a folder of scripts and helpers into My scripts', async ({
  page,
}, testInfo) => {
  test.skip(
    process.env.JOSEPH_SCRIPT_TESTS !== '1',
    'Build the isolated runner and enable JOSEPH_SCRIPT_TESTS=1'
  );
  const stamp = Date.now();
  const root = testInfo.outputPath('import-repo');
  await mkdir(join(root, 'levels'), {recursive: true});
  await mkdir(join(root, 'studies'), {recursive: true});
  await writeFile(join(root, 'levels', '__init__.py'), 'from . import calc\n');
  await writeFile(
    join(root, 'levels', 'calc.py'),
    "def mid(bar):\n    return (bar['high'] + bar['low']) / 2\n"
  );
  await writeFile(
    join(root, 'studies', 'mid.py'),
    [
      'import joseph_script',
      'from levels import calc',
      'class Mid(joseph_script.Indicator):',
      `    ID = 'browser_mid_${stamp}'`,
      "    TITLE = 'Imported midpoint'",
      "    INPUTS = {'width': joseph_script.Input(2, title='Width', minimum=1)}",
      '    def on_bar(self, ctx):',
      "        ctx.plot('Mid', calc.mid(ctx.bar))",
      '',
    ].join('\n')
  );
  await page.goto('/');
  await page.getByTestId('indicators-menu').click();
  const library = page.getByRole('dialog', {name: 'Indicators'});
  await library.getByTestId('import-scripts').click();
  await library.getByTestId('import-folder-input').setInputFiles(root);
  await expect(library).toContainText('Imported midpoint', {timeout: 30_000});
  await expect(library).toContainText(/created/i);
  await expect(library.getByRole('tab', {name: 'My scripts'})).toHaveAttribute(
    'aria-selected',
    'true'
  );
  await library
    .getByRole('button', {name: 'Add Imported midpoint', exact: true})
    .click();
  await library
    .getByRole('button', {name: 'Close indicators', exact: true})
    .click();
  const legend = page.getByLabel('Active indicators');
  await expect(legend).toContainText('Imported midpoint');
  await legend
    .getByRole('button', {name: 'Imported midpoint settings'})
    .click();
  await expect(
    page.getByTestId('indicator-settings').getByLabel('Width')
  ).toHaveValue('2');
});

test('MCP starts with the backend and controls an explicitly enabled browser across panels', async ({
  page,
  request,
}) => {
  await page.goto('/');
  await page.getByRole('tab', {name: 'MCP', exact: true}).click();
  const panel = page.getByRole('region', {name: 'MCP settings'});
  await panel.getByLabel('Allow writes', {exact: true}).check();
  await panel.getByRole('button', {name: 'Create MCP connection'}).click();
  const token = await panel
    .getByRole('textbox', {name: /One-time MCP token/})
    .inputValue();
  await panel.getByLabel('Enable MCP browser control for this window').check();
  await expect(panel).toContainText('Browser control connected');
  const headers = {
    'Authorization': `Bearer ${token}`,
    'Accept': 'application/json, text/event-stream',
    'Mcp-Protocol-Version': '2026-07-28',
  };
  const meta = {
    'io.modelcontextprotocol/protocolVersion': '2026-07-28',
    'io.modelcontextprotocol/clientCapabilities': {},
  };
  const discovery = await request.post(
    `${API.NEXT_PUBLIC_MARKET_API_URL}/mcp`,
    {
      headers: {...headers, 'Mcp-Method': 'tools/list'},
      data: {
        jsonrpc: '2.0',
        id: 1,
        method: 'tools/list',
        params: {_meta: meta},
      },
    }
  );
  expect(discovery.status()).toBe(200);
  const tools = (await discovery.json()).result.tools as Array<{name: string}>;
  expect(tools.some(tool => tool.name === 'market_get_scripts')).toBe(true);
  expect(tools.some(tool => tool.name.includes('connections'))).toBe(false);
  const sessions = await request.get(
    `${API.NEXT_PUBLIC_MARKET_API_URL}/v1/terminal/sessions`,
    {headers: AUTH}
  );
  const sessionId = (await sessions.json()).sessions[0]?.session_id as
    string | undefined;
  expect(sessionId).toBeTruthy();
  const actions = tools.find(
    tool =>
      tool.name.startsWith('market_post_terminal_sessions_') &&
      tool.name.endsWith('_actions')
  );
  expect(actions).toBeDefined();
  const openEditor = await request.post(
    `${API.NEXT_PUBLIC_MARKET_API_URL}/mcp`,
    {
      headers: {
        ...headers,
        'Mcp-Method': 'tools/call',
        'Mcp-Name': actions?.name ?? '',
      },
      data: {
        jsonrpc: '2.0',
        id: 2,
        method: 'tools/call',
        params: {
          _meta: meta,
          name: actions?.name,
          arguments: {
            path: {session_id: sessionId},
            body: {
              operation: 'command',
              command_id: 'shell.showPanel',
              arguments: {slot: 'bottom-panel', id: 'shell.python'},
            },
          },
        },
      },
    }
  );
  expect((await openEditor.json()).result.isError).not.toBe(true);
  await expect(
    page.getByRole('region', {name: 'Python scripts'})
  ).toBeVisible();
  const theme = await request.post(`${API.NEXT_PUBLIC_MARKET_API_URL}/mcp`, {
    headers: {
      ...headers,
      'Mcp-Method': 'tools/call',
      'Mcp-Name': actions?.name ?? '',
    },
    data: {
      jsonrpc: '2.0',
      id: 3,
      method: 'tools/call',
      params: {
        _meta: meta,
        name: actions?.name,
        arguments: {
          path: {session_id: sessionId},
          body: {operation: 'theme', arguments: {theme: 'light'}},
        },
      },
    },
  });
  expect((await theme.json()).result.isError).not.toBe(true);
  await expect(page.locator('[data-theme="light"]').first()).toBeVisible();
  const metadata = await request.get(
    `${API.NEXT_PUBLIC_MARKET_API_URL}/.well-known/oauth-protected-resource/mcp`
  );
  expect(metadata.status()).toBe(200);
  expect((await metadata.json()).authorization_servers).toBeUndefined();
});

test('a fast isolated study reaches the browser before a slow sibling', async ({
  page,
  request,
}) => {
  test.skip(
    process.env.JOSEPH_SCRIPT_TESTS !== '1',
    'Requires the isolated Docker runner'
  );
  const suffix = String(Date.now());
  const slow = `stream-slow-${suffix}`;
  const fast = `stream-fast-${suffix}`;
  for (const [id, delay] of [
    [slow, '2'],
    [fast, '0'],
  ]) {
    const saved = await request.post(`${MARKET}/v1/scripts`, {
      headers: AUTH,
      data: {
        script_id: id,
        kind: 'indicator',
        name: id,
        source: `from joseph_script import Indicator\nimport time\nclass Probe(Indicator):\n    def on_bar(self, ctx):\n        if ctx.bar_index == 0:\n            time.sleep(${delay})\n        ctx.plot('Close', ctx.bar['close'])\n`,
      },
    });
    expect(saved.status()).toBe(201);
  }
  await page.goto('/');
  const completed = await page.evaluate(
    async ({market, auth, slowId, fastId}) => {
      const response = await fetch(`${market}/v1/scripts/run-batch/stream`, {
        method: 'POST',
        headers: {...auth, 'Content-Type': 'application/json'},
        body: JSON.stringify({
          instrument_id: 'mock:perp:BTCUSD',
          tf: '1m',
          limit: 10,
          runs: [{script_id: slowId}, {script_id: fastId}],
        }),
      });
      if (!response.ok || !response.body) {
        throw new Error('Missing study stream');
      }
      const reader = response.body.getReader();
      const decoder = new TextDecoder();
      const indices: number[] = [];
      let pending = '';
      for (;;) {
        const {done, value} = await reader.read();
        pending += decoder.decode(value, {stream: !done});
        let newline: number;
        while ((newline = pending.indexOf('\n')) >= 0) {
          const line = pending.slice(0, newline);
          pending = pending.slice(newline + 1);
          if (!line.trim()) continue;
          // The server's authenticated stream follows ScriptBatchFrame.
          const frame = JSON.parse(line) as ScriptBatchFrame;
          if (frame.entry.error) throw new Error(frame.entry.error);
          indices.push(frame.index);
        }
        if (done) break;
      }
      return indices;
    },
    {market: MARKET, auth: AUTH, slowId: slow, fastId: fast}
  );
  expect(completed).toEqual([1, 0]);
});
