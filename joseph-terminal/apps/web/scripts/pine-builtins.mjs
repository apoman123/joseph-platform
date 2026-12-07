/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Writes the Pine Script v6 built-in names the script editor
 * highlights and completes, `src/shell/editor/pine-builtins.json`, from the
 * reference inventory in
 * `docs/migration/opentern-study/02-builtins-coverage.md`.
 *
 * Only names are read (functions, variables, constants, types, keywords
 * and annotations of the namespace and language tables); operators,
 * methods and the coverage notes are left out. With `--check` nothing is
 * written and the exit status is 1 when the committed file is stale.
 */

import {readFileSync, writeFileSync} from 'node:fs';
import {dirname, join} from 'node:path';
import {fileURLToPath} from 'node:url';

const WEB_DIR = join(dirname(fileURLToPath(import.meta.url)), '..');
const SOURCE = join(
  WEB_DIR,
  '..',
  '..',
  '..',
  'docs',
  'migration',
  'opentern-study',
  '02-builtins-coverage.md'
);
const OUTPUT = join(WEB_DIR, 'src', 'shell', 'editor', 'pine-builtins.json');

/** Kinds kept, mapped to their output list. */
const KINDS = {
  function: 'functions',
  variable: 'variables',
  constant: 'constants',
  type: 'types',
  keyword: 'keywords',
  annotation: 'annotations',
};

/**
 * Reads the built-in names of the inventory.
 * @param {string} text Markdown of the inventory.
 * @return {Record<string, string[]>} Sorted unique names per kind, plus the
 *     namespaces (the part before the first dot of dotted names).
 */
export function parseBuiltins(text) {
  const lists = Object.fromEntries(
    Object.values(KINDS).map(name => [name, new Set()])
  );
  const methods = text.indexOf('\n## Methods');
  const body = methods < 0 ? text : text.slice(0, methods);
  const row = /^\| `([^`]+)` \| (\w+) \|/;
  for (const line of body.split('\n')) {
    const match = row.exec(line);
    if (!match) continue;
    const [, name, kind] = match;
    const list = KINDS[kind];
    if (!list) continue;
    // Keywords such as `for...in` are spelled out by their parts.
    if (list === 'keywords' && !/^[a-z]+$/.test(name)) continue;
    lists[list].add(name);
  }
  const namespaces = new Set();
  for (const list of ['functions', 'variables', 'constants', 'types']) {
    for (const name of lists[list]) {
      if (name.includes('.')) namespaces.add(name.split('.')[0]);
    }
  }
  const sorted = Object.fromEntries(
    Object.entries(lists).map(([name, set]) => [name, [...set].sort()])
  );
  return {...sorted, namespaces: [...namespaces].sort()};
}

/**
 * Generates the JSON text.
 * @return {string} Pretty-printed JSON with a final newline.
 */
function generate() {
  const data = parseBuiltins(readFileSync(SOURCE, 'utf8'));
  return `${JSON.stringify(data, null, 2)}\n`;
}

/** Writes or checks the output file. */
function main() {
  const text = generate();
  if (process.argv.includes('--check')) {
    let current = '';
    try {
      current = readFileSync(OUTPUT, 'utf8');
    } catch {
      // A missing file is stale.
    }
    if (current !== text) {
      console.error(
        `${OUTPUT} is stale; run node apps/web/scripts/pine-builtins.mjs`
      );
      process.exit(1);
    }
    return;
  }
  writeFileSync(OUTPUT, text);
  console.log(`Wrote ${OUTPUT}`);
}

if (process.argv[1] === fileURLToPath(import.meta.url)) main();
