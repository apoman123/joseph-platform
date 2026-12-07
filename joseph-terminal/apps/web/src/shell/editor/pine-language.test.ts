/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The Pine Script editing mode: token styles, indentation
 * after block lines, comment toggling, quiet completion in comments and
 * the built-in name list generated from the reference inventory.
 */

import {execFileSync} from 'node:child_process';
import {existsSync} from 'node:fs';
import {join} from 'node:path';
import {CompletionContext} from '@codemirror/autocomplete';
import {toggleComment} from '@codemirror/commands';
import {getIndentation, indentUnit} from '@codemirror/language';
import {EditorSelection, EditorState} from '@codemirror/state';
import {describe, expect, it} from 'vitest';
import {
  inCommentOrString,
  pine,
  pineCompletions,
  pineNameStyle,
  pineTokens,
} from './pine-language';

/**
 * Returns the styled tokens of one line, without whitespace.
 * @param line Pine line.
 * @return `[text, style]` pairs.
 */
function styled(line: string): Array<[string, string | null]> {
  return (pineTokens([line])[0] ?? []).filter(([text]) => text.trim() !== '');
}

describe('Pine tokenizer', () => {
  it('styles keywords, built-ins, literals and comments', () => {
    expect(styled('avg = ta.sma(close, 20) // mean')).toEqual([
      ['avg', 'variableName'],
      ['=', 'operator'],
      ['ta.sma', 'variableName.function.standard'],
      ['(', 'bracket'],
      ['close', 'variableName.standard'],
      [',', 'punctuation'],
      ['20', 'number'],
      [')', 'bracket'],
      ['// mean', 'lineComment'],
    ]);
    expect(styled('//@version=6')).toEqual([['//@version=6', 'meta']]);
    expect(styled('if x and not na(y)').map(([, style]) => style)).toEqual([
      'keyword',
      'variableName',
      'keyword',
      'keyword',
      'null',
      'bracket',
      'variableName',
      'bracket',
    ]);
    expect(styled('c = color.red')[2]).toEqual([
      'color.red',
      'variableName.constant',
    ]);
    expect(styled('s = "a \\" b"')[2]).toEqual(['"a \\" b"', 'string']);
    expect(styled('k = #ff000080')[2]).toEqual(['#ff000080', 'color']);
  });

  it('separates the declaration call and types', () => {
    expect(pineNameStyle('indicator', true)).toBe('keyword');
    expect(pineNameStyle('float', false)).toBe('typeName');
    expect(pineNameStyle('bar_index', false)).toBe('variableName.standard');
    expect(pineNameStyle('ta', false)).toBe('namespace');
    expect(pineNameStyle('mine', true)).toBe('variableName.function');
  });

  it('indents after block lines and dedents else', () => {
    const state = EditorState.create({
      doc: 'f(x) =>\n\nif close > open\n\nelse\nplot(close)\n',
      extensions: [pine(), indentUnit.of('    ')],
    });
    const at = (line: number) =>
      getIndentation(state, state.doc.line(line).from);
    expect(at(2)).toBe(4);
    expect(at(4)).toBe(4);
    expect(at(5)).toBe(0);
    expect(at(6)).toBe(4);
  });

  it('toggles // comments', () => {
    let state = EditorState.create({
      doc: 'plot(close)',
      extensions: [pine()],
      selection: EditorSelection.cursor(0),
    });
    toggleComment({
      state,
      dispatch: transaction => {
        state = transaction.state;
      },
    });
    expect(state.doc.toString()).toBe('// plot(close)');
  });

  it('completes built-ins and declared names, never in comments', () => {
    const state = EditorState.create({
      doc: 'myLen = 5\nta.sm\n// ta.sm',
      extensions: [pine()],
    });
    const line2 = state.doc.line(2).to;
    const result = pineCompletions(new CompletionContext(state, line2, false));
    const labels = result?.options.map(option => option.label) ?? [];
    expect(result?.from).toBe(state.doc.line(2).from);
    expect(labels).toContain('ta.sma');
    expect(labels).toContain('myLen');
    expect(
      pineCompletions(new CompletionContext(state, state.doc.length, false))
    ).toBeNull();
    expect(inCommentOrString('x = "a // b', '//')).toBe(true);
    expect(inCommentOrString('x = "a" // b', '//')).toBe(true);
    expect(inCommentOrString('x = "a" + b', '//')).toBe(false);
  });

  it('keeps the built-in names in step with the reference inventory', () => {
    const web = join(__dirname, '..', '..', '..');
    const inventory = join(
      web,
      '..',
      '..',
      '..',
      'docs',
      'migration',
      'opentern-study',
      '02-builtins-coverage.md'
    );
    if (!existsSync(inventory)) return;
    // Exits non-zero, failing the test, when the JSON is stale.
    execFileSync('node', [
      join(web, 'scripts', 'pine-builtins.mjs'),
      '--check',
    ]);
  });
});
