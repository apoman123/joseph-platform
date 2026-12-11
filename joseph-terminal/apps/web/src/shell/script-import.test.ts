/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Selection rules of the script import, and the preview of
 * what `.pine` files become: role, script id, libraries first, files that
 * share an id and files that would add a version to an existing script.
 */

import {describe, expect, it} from 'vitest';
import type {ScriptVersion} from '@joseph/contracts';
import {
  IMPORT_MAX_FILE_BYTES,
  ImportSelectionError,
  importPath,
  importable,
  pineSlug,
  pineTarget,
  planImport,
  prepareImport,
  readImportSelection,
  type SelectedFile,
} from './script-import';

/**
 * Builds a selected file.
 * @param path Relative path; the folder-selection path when it has a slash.
 * @param source File text.
 * @param size Reported size, the text length by default.
 * @return File as a file input provides it.
 */
function selected(path: string, source = '', size?: number): SelectedFile {
  const folder = path.includes('/');
  return {
    name: path.split('/').at(-1) ?? path,
    webkitRelativePath: folder ? path : '',
    size: size ?? source.length,
    text: async () => source,
  };
}

describe('script import selection', () => {
  it('keeps package paths and leaves out tooling, tests and other files', async () => {
    const result = await readImportSelection([
      selected('repo/src/pkg/band.py', 'class Band: ...'),
      selected('repo/src/pkg/__init__.py'),
      selected('repo/src/pkg/util/__init__.py'),
      selected('repo/README.md'),
      selected('repo/setup.py'),
      selected('repo/src/pkg/test_band.py'),
      selected('repo/src/pkg/band_test.py'),
      selected('repo/conftest.py'),
      selected('repo/tests/helpers.py'),
      selected('repo/.venv/lib/x.py'),
      selected('repo/venv/lib/x.py'),
      selected('repo/src/pkg/__pycache__/band.py'),
      selected('repo/node_modules/x.py'),
      selected('repo/build/lib/pkg/band.py'),
      selected('repo/.git/hooks/x.py'),
    ]);
    expect(result.files).toEqual([
      {path: 'repo/src/pkg/__init__.py', source: ''},
      {path: 'repo/src/pkg/band.py', source: 'class Band: ...'},
      {path: 'repo/src/pkg/util/__init__.py', source: ''},
    ]);
    expect(result.skipped).toEqual([]);
    expect(result.ignored).toBe(12);
  });

  it('uses file names for single files and never ignores the chosen folder', () => {
    expect(importPath({name: 'band.py', webkitRelativePath: ''})).toBe(
      'band.py'
    );
    expect(importable('band.py', false)).toBe(true);
    expect(importable('test/band.py', true)).toBe(true);
    expect(importable('repo/test/band.py', true)).toBe(false);
  });

  it('reports files over 64 KiB and refuses empty or oversized selections', async () => {
    const result = await readImportSelection([
      selected('big.py', '', IMPORT_MAX_FILE_BYTES + 1),
      selected('small.py', 'x = 1'),
    ]);
    expect(result.files.map(file => file.path)).toEqual(['small.py']);
    expect(result.skipped).toEqual([
      {path: 'big.py', reason: 'larger than 64 KiB'},
    ]);
    await expect(readImportSelection([selected('notes.txt')])).rejects.toThrow(
      'No Python (.py) or Pine (.pine) script files'
    );
    const many = Array.from({length: 501}, (_, index) =>
      selected(`m${index}.py`)
    );
    await expect(readImportSelection(many)).rejects.toThrow('at most 500');
    const heavy = Array.from({length: 70}, (_, index) =>
      selected(`h${index}.py`, '', 60 * 1024)
    );
    await expect(readImportSelection(heavy)).rejects.toBeInstanceOf(
      ImportSelectionError
    );
  });

  it('accepts .pine files next to .py files', async () => {
    expect(importable('band.pine', false)).toBe(true);
    expect(importable('repo/tests/band.pine', true)).toBe(false);
    const result = await readImportSelection([
      selected('repo/a.pine', 'indicator("A")'),
      selected('repo/b.py', 'x = 1'),
    ]);
    expect(result.files.map(file => file.path)).toEqual([
      'repo/a.pine',
      'repo/b.py',
    ]);
  });
});

describe('Pine import preview', () => {
  it('names scripts as the Market service does', () => {
    expect(pineSlug('My_RSI')).toBe('my-rsi');
    expect(pineSlug('  Band  Width ')).toBe('band-width');
    expect(pineSlug('2fast')).toBeNull();
    expect(pineTarget('x/My_RSI.pine', 'indicator("RSI")\n')).toEqual({
      path: 'x/My_RSI.pine',
      kind: 'indicator',
      scriptId: 'my-rsi',
      error: null,
    });
    expect(pineTarget('old.pine', 'study("Old")').kind).toBe('indicator');
    expect(
      pineTarget('lib.pine', '//@version=6\nlibrary(title = "BandMath")\n')
    ).toMatchObject({kind: 'library', scriptId: 'bandmath'});
    expect(pineTarget('none.pine', 'plot(close)').error).toBe(
      'no indicator(), strategy() or library() declaration'
    );
  });

  it('orders libraries first and finds duplicates and collisions', () => {
    const existing = {
      script_id: 'band',
      kind: 'indicator',
      name: 'Band',
      source: '',
      source_hash: 'h',
      version: 3,
      created_at_ms: 0,
    } satisfies ScriptVersion;
    const plan = planImport(
      [
        {path: 'a.py', source: 'x = 1'},
        {path: 'band.pine', source: 'indicator("Band")'},
        {path: 'Band.pine', source: 'indicator("Twin")'},
        {path: 'z.pine', source: 'library("Tools")'},
      ],
      [existing]
    );
    expect(plan.files.map(file => file.path)).toEqual([
      'z.pine',
      'Band.pine',
      'a.py',
    ]);
    expect(plan.duplicates).toEqual([
      {path: 'band.pine', reason: 'saves to script id band, as Band.pine does'},
    ]);
    expect(plan.collisions).toEqual([
      {path: 'Band.pine', scriptId: 'band', existing},
    ]);
    const selection = {
      files: [
        {path: 'Band.pine', source: 'indicator("Band")'},
        {path: 'b.py', source: 'x = 1'},
      ] as [{path: string; source: string}, {path: string; source: string}],
      skipped: [],
      ignored: 0,
    };
    expect(
      prepareImport(selection, [existing], 'no runtime', () => false)
    ).toEqual({
      files: [],
      skipped: [
        {path: 'b.py', reason: 'no runtime'},
        {path: 'Band.pine', reason: 'kept your script band'},
      ],
    });
    expect(
      prepareImport(selection, [existing], null, () => true).files.map(
        file => file.path
      )
    ).toEqual(['Band.pine', 'b.py']);
  });
});
