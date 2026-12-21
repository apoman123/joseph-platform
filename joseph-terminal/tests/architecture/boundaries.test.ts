/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Architecture tests: the dependency-cruiser rules, the
 * lightweight-charts (LWC) adapter boundary, render-only indicator
 * visualization and the absence of signing or secret APIs in browser code.
 */

import {spawnSync} from 'node:child_process';
import {readFileSync, readdirSync, statSync} from 'node:fs';
import {join, relative} from 'node:path';
import {describe, expect, it} from 'vitest';

/** The joseph-terminal directory. */
const ROOT = join(__dirname, '..', '..');

/**
 * Lists the non-test `.ts`/`.tsx` files under a directory, recursively,
 * skipping `node_modules` and Next.js build folders.
 * @param dir Absolute path of the directory to walk.
 * @return Absolute paths of the source files found.
 */
function sources(dir: string): string[] {
  const out: string[] = [];
  for (const name of readdirSync(dir)) {
    if (name === 'node_modules' || name.startsWith('.next')) continue;
    const path = join(dir, name);
    if (statSync(path).isDirectory()) out.push(...sources(path));
    else if (/\.tsx?$/.test(name) && !/\.test\.tsx?$/.test(name)) {
      out.push(path);
    }
  }
  return out;
}

describe('module boundaries', () => {
  it('dependency-cruiser finds no violations', () => {
    // Windows installs the bin shim as `depcruise.CMD`, and Node runs .cmd
    // shims only through a shell since the CVE-2024-27980 change.
    const windows = process.platform === 'win32';
    const result = spawnSync(
      join(
        ROOT,
        'node_modules',
        '.bin',
        windows ? 'depcruise.CMD' : 'depcruise'
      ),
      [
        '--config',
        '.dependency-cruiser.cjs',
        '--output-type',
        'err',
        'apps',
        'packages',
      ],
      {cwd: ROOT, encoding: 'utf8', shell: windows}
    );
    expect(result.stdout + result.stderr).not.toMatch(/\berror\b/);
    expect(result.status).toBe(0);
  }, 120_000);

  it('only the LWC adapter imports lightweight-charts', () => {
    const offenders = [
      ...sources(join(ROOT, 'packages')),
      ...sources(join(ROOT, 'apps', 'web', 'src')),
    ]
      .filter(file =>
        /from 'lightweight-charts'/.test(readFileSync(file, 'utf8'))
      )
      // `relative` yields backslashes on Windows; the boundary list uses
      // the POSIX spelling everywhere.
      .map(file => relative(ROOT, file).replaceAll('\\', '/'));
    expect(offenders.sort()).toEqual([
      'packages/chart-core/src/adapters/lwc/lwc-chart-options.ts',
      'packages/chart-core/src/adapters/lwc/lwc-chart-port.ts',
      'packages/chart-core/src/adapters/lwc/lwc-conversions.ts',
      'packages/chart-core/src/adapters/lwc/lwc-primitives.ts',
    ]);
  });

  it('no browser source references venue signing or secrets APIs', () => {
    const offenders = [
      ...sources(join(ROOT, 'packages')),
      ...sources(join(ROOT, 'apps', 'web', 'src')),
    ].filter(file =>
      /(api[_-]?secret|signTypedData|privateKey|HMAC_SHA256|createHmac)/i.test(
        readFileSync(file, 'utf8')
      )
    );
    expect(offenders.map(file => relative(ROOT, file))).toEqual([]);
  });
});
