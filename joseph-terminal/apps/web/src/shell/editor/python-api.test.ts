/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Completion of the Python `joseph_script` API: context
 * members after `ctx.`, quiet in comments and strings, and the hand-kept
 * lists in step with the Market service's sources.
 */

import {existsSync, readFileSync} from 'node:fs';
import {join} from 'node:path';
import {CompletionContext} from '@codemirror/autocomplete';
import {python} from '@codemirror/lang-python';
import {ensureSyntaxTree} from '@codemirror/language';
import {EditorState} from '@codemirror/state';
import {describe, expect, it} from 'vitest';
import {
  CLASS_ATTRIBUTES,
  CONTEXT_MEMBERS,
  MODULE_NAMES,
  josephScriptCompletions,
} from './python-api';

/** The Market service's Python sources, when this checkout has them. */
const ENGINE = join(
  __dirname,
  '..',
  '..',
  '..',
  '..',
  '..',
  '..',
  'joseph-market-engine',
  'src'
);

/**
 * Returns the completion labels at the end of a document.
 * @param doc Python source.
 * @return Labels, or null when completion stays quiet.
 */
function labelsAtEnd(doc: string): string[] | null {
  const state = EditorState.create({doc, extensions: [python()]});
  ensureSyntaxTree(state, state.doc.length, 5000);
  const result = josephScriptCompletions(
    new CompletionContext(state, state.doc.length, false)
  );
  return result ? result.options.map(option => option.label) : null;
}

describe('joseph_script completion', () => {
  it('offers context members after ctx.', () => {
    const labels = labelsAtEnd('def on_bar(self, ctx):\n    ctx.pl');
    expect(labels).toContain('plot');
    expect(labels).toContain('entry');
    expect(labels).toContain('bar_index');
  });

  it('offers module names and class attributes', () => {
    expect(labelsAtEnd('import joseph_script\njoseph_script.In')).toContain(
      'Indicator'
    );
    const top = labelsAtEnd('class A(Ind');
    expect(top).toContain('Indicator');
    expect(top).toContain('INPUTS');
  });

  it('stays quiet in comments and strings', () => {
    expect(labelsAtEnd('# ctx.pl')).toBeNull();
    expect(labelsAtEnd('x = "ctx.pl')).toBeNull();
    expect(labelsAtEnd('x = foo.ba')).toBeNull();
  });

  it('lists every public Context method and SDK class', () => {
    const worker = join(ENGINE, 'joseph', 'scripts', 'worker.py');
    const sdk = join(ENGINE, 'joseph_script', '__init__.py');
    if (!existsSync(worker) || !existsSync(sdk)) return;
    const text = readFileSync(worker, 'utf8');
    const start = text.indexOf('\nclass Context');
    const end = text.indexOf('\nclass ', start + 1);
    const methods = [
      ...text.slice(start, end).matchAll(/^ {4}def ([a-z]\w*)\(/gm),
    ]
      .map(match => match[1])
      .filter(
        name => !['advance', 'next_stage', 'finish'].includes(name ?? '')
      );
    const members = new Set(CONTEXT_MEMBERS.map(item => item.name));
    expect(methods.filter(name => !members.has(name ?? ''))).toEqual([]);
    const classes = [
      ...readFileSync(sdk, 'utf8').matchAll(/^class ([A-Z]\w*)/gm),
    ].map(match => match[1]);
    const names = new Set(MODULE_NAMES.map(item => item.name));
    expect(classes.filter(name => !names.has(name ?? ''))).toEqual([]);
    const attributes = [
      ...readFileSync(sdk, 'utf8').matchAll(/^ {4}([A-Z_]+): ClassVar/gm),
    ].map(match => match[1]);
    expect(attributes.sort()).toEqual(
      CLASS_ATTRIBUTES.map(item => item.name).sort()
    );
  });
});
