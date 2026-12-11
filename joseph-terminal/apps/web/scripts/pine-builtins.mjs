/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Writes the Pine Script v6 reference the script editor
 * highlights, completes and documents on hover,
 * `src/shell/editor/pine-builtins.json`.
 *
 * Built-in functions (every overload with its parameters, their qualified
 * types and the returned type), methods, variables and constants come from
 * the engine's v6 signature table, `crates/pine/src/check/v6.sigs`.
 * Language keywords, type names and compiler annotations, which the table
 * does not list, come from the reference inventory in
 * `docs/migration/opentern-study/02-builtins-coverage.md`. With `--check`
 * nothing is written and the exit status is 1 when the committed file is
 * stale.
 */

import {readFileSync, writeFileSync} from 'node:fs';
import {dirname, join} from 'node:path';
import {fileURLToPath} from 'node:url';

const WEB_DIR = join(dirname(fileURLToPath(import.meta.url)), '..');
const ROOT = join(WEB_DIR, '..', '..', '..');
const SIGNATURES = join(ROOT, 'crates', 'pine', 'src', 'check', 'v6.sigs');
const INVENTORY = join(
  ROOT,
  'docs',
  'migration',
  'opentern-study',
  '02-builtins-coverage.md'
);
const OUTPUT = join(WEB_DIR, 'src', 'shell', 'editor', 'pine-builtins.json');

/** Qualifier letters of the signature table. */
const QUALIFIERS = {c: 'const', i: 'input', s: 'simple', S: 'series'};

/** Inventory kinds kept, mapped to their output list. */
const LANGUAGE_KINDS = {
  type: 'types',
  keyword: 'keywords',
  annotation: 'annotations',
};

/**
 * Reads the keywords, types and annotations of the reference inventory.
 * @param {string} text Markdown of the inventory.
 * @return {{keywords: string[], types: string[], annotations: string[]}}
 *     Sorted unique names per kind.
 */
export function parseLanguage(text) {
  const lists = {keywords: new Set(), types: new Set(), annotations: new Set()};
  const methods = text.indexOf('\n## Methods');
  const body = methods < 0 ? text : text.slice(0, methods);
  const row = /^\| `([^`]+)` \| (\w+) \|/;
  for (const line of body.split('\n')) {
    const match = row.exec(line);
    if (!match) continue;
    const [, name, kind] = match;
    const list = LANGUAGE_KINDS[kind];
    if (!list) continue;
    // Keywords such as `for...in` are spelled out by their parts.
    if (list === 'keywords' && !/^[a-z]+$/.test(name)) continue;
    lists[list].add(name);
  }
  return {
    keywords: [...lists.keywords].sort(),
    types: [...lists.types].sort(),
    annotations: [...lists.annotations].sort(),
  };
}

/**
 * Turns one qualified type of the table into reference text.
 * @param {string} text Such as `series@float`, `void` or `array<float>`.
 * @return {string} Such as `series float`, `void` or `array<float>`.
 */
export function typeText(text) {
  const at = text.lastIndexOf('@');
  if (at < 0) return text;
  const qualifier = text.slice(0, at);
  const type = text.slice(at + 1);
  return `${qualifier} ${type}`;
}

/**
 * Turns the accepted types of one parameter into reference text: types
 * that share a qualifier are joined with `/`, as TradingView writes them.
 * @param {string} text Such as `int@S,float@S` or `array<>@-`.
 * @return {string} Such as `series int/float` or `array<>`.
 */
export function acceptedText(text) {
  const groups = new Map();
  for (const part of text.split(/,(?![^<]*>)/)) {
    const at = part.lastIndexOf('@');
    const type = at < 0 ? part : part.slice(0, at);
    const letter = at < 0 ? '-' : part.slice(at + 1);
    const qualifier = QUALIFIERS[letter] ?? '';
    const shown = type.replace(/^\[const(\w+)\.\.\.\]$/, 'const $1[]');
    groups.set(qualifier, [...(groups.get(qualifier) ?? []), shown]);
  }
  return [...groups]
    .map(([qualifier, types]) =>
      qualifier ? `${qualifier} ${types.join('/')}` : types.join('/')
    )
    .join(', ');
}

/**
 * Returns the base type a value of a qualified type has, as receivers of
 * methods name it.
 * @param {string} text Such as `series@label`, `array<float>` or `void`.
 * @return {string} Such as `label`, `array` or `void`.
 */
export function baseType(text) {
  const at = text.lastIndexOf('@');
  const type = at < 0 ? text : text.slice(at + 1);
  return type.replace(/<.*$/, '');
}

/**
 * Splits a parameter list of the table, whose types may hold commas.
 * @param {string} text `;`-separated parameters.
 * @return {Array<string>} One part per parameter.
 */
function splitParams(text) {
  return text === '' ? [] : text.split(';');
}

/**
 * Reads the signature table.
 * @param {string} text Contents of `v6.sigs`.
 * @return {object} `functions` (overloads by name, generic placeholders
 *     removed from the name and kept in `generic`), `methods` (by name, as
 *     `[function, receiver type]` pairs), and the types of `variables` and
 *     `constants`.
 */
export function parseSignatures(text) {
  const functions = {};
  const methods = {};
  const variables = {};
  const constants = {};
  for (const line of text.split('\n')) {
    if (line === '' || line.startsWith('#')) continue;
    const [kind, name, third = '', fourth = ''] = line.split('\t');
    if (kind === 'f') {
      const generic = /<[^>]*>$/.exec(name);
      const key = generic ? name.slice(0, generic.index) : name;
      const params = splitParams(fourth).map(param => {
        const equals = param.indexOf('=');
        return [param.slice(0, equals), acceptedText(param.slice(equals + 1))];
      });
      const overload = {returns: typeText(third), params};
      if (generic) overload.generic = generic[0];
      functions[key] = [...(functions[key] ?? []), overload];
    } else if (kind === 'm') {
      const receivers = [
        ...new Set(fourth.split(/,(?![^<]*>)/).map(baseType)),
      ].join('/');
      methods[name] = [...(methods[name] ?? []), [third, receivers]];
    } else if (kind === 'v') {
      variables[name] = typeText(third);
    } else if (kind === 'k') {
      constants[name] = typeText(third);
    }
  }
  return {functions, methods, variables, constants};
}

/**
 * Builds the editor reference from both sources.
 * @param {string} signatures Contents of `v6.sigs`.
 * @param {string} inventory Markdown of the reference inventory.
 * @return {object} The JSON value written to the output file.
 */
export function buildReference(signatures, inventory) {
  const language = parseLanguage(inventory);
  const table = parseSignatures(signatures);
  const namespaces = new Set();
  for (const list of [table.functions, table.variables, table.constants]) {
    for (const name of Object.keys(list)) {
      if (name.includes('.')) namespaces.add(name.split('.')[0]);
    }
  }
  /**
   * Returns an object with its keys sorted.
   * @param {Record<string, unknown>} value Object.
   * @return {Record<string, unknown>} The same entries, sorted by key.
   */
  const sorted = value =>
    Object.fromEntries(
      Object.entries(value).sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0))
    );
  return {
    source: 'crates/pine/src/check/v6.sigs',
    ...language,
    namespaces: [...namespaces].sort(),
    functions: sorted(table.functions),
    methods: sorted(table.methods),
    variables: sorted(table.variables),
    constants: sorted(table.constants),
  };
}

/**
 * Writes the reference as JSON with one entry of each list per line, so
 * a change to the table shows as a small diff.
 * @param {Record<string, unknown>} data The reference.
 * @return {string} JSON with a final newline.
 */
export function formatReference(data) {
  const fields = Object.entries(data).map(([key, value]) => {
    let text;
    if (Array.isArray(value)) {
      text = `[\n${value.map(item => `  ${JSON.stringify(item)}`).join(',\n')}\n ]`;
    } else if (value !== null && typeof value === 'object') {
      const entries = Object.entries(value).map(
        ([name, item]) => `  ${JSON.stringify(name)}: ${JSON.stringify(item)}`
      );
      text = `{\n${entries.join(',\n')}\n }`;
    } else {
      text = JSON.stringify(value);
    }
    return ` ${JSON.stringify(key)}: ${text}`;
  });
  return `{\n${fields.join(',\n')}\n}\n`;
}

/**
 * Generates the JSON text.
 * @return {string} JSON with a final newline.
 */
function generate() {
  return formatReference(
    buildReference(
      readFileSync(SIGNATURES, 'utf8'),
      readFileSync(INVENTORY, 'utf8')
    )
  );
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
