/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/** @fileoverview Tests for the managed-script client's import call. */

import {describe, expect, it, vi} from 'vitest';
import {ApiError} from '../src/client/http';
import type {ScriptImport} from '../src/generated/contracts';
import {PythonClient} from '../src/client/python';

/**
 * Builds a client whose fetch answers every request with one response.
 * @param status HTTP status of the response.
 * @param body Value the response carries as JSON.
 * @return Client and the requests it made, in order.
 */
function clientAnswering(
  status: number,
  body: unknown
): {client: PythonClient; calls: Array<{url: string; init: RequestInit}>} {
  const calls: Array<{url: string; init: RequestInit}> = [];
  const fetchImpl = vi.fn(async (url: string, init: RequestInit) => {
    calls.push({url, init});
    return new Response(JSON.stringify(body), {status});
  });
  const client = new PythonClient({
    baseUrl: 'http://engine.test/',
    getToken: () => 'tok',
    // The mock covers the one call shape the client uses, not every
    // overload of `fetch`.
    fetchImpl: fetchImpl as unknown as typeof fetch,
  });
  return {client, calls};
}

describe('PythonClient script import', () => {
  it('posts the selected files and returns the outcome per script', async () => {
    const {client, calls} = clientAnswering(200, {
      files: 2,
      scripts: [
        {
          path: 'pkg/band.py',
          kind: 'indicator',
          status: 'created',
          script_id: 'band',
          name: 'Band',
          version: 1,
          modules: 1,
          error: null,
        },
      ],
      skipped: [],
    });
    const files: ScriptImport['files'] = [
      {path: 'pkg/__init__.py', source: ''},
      {path: 'pkg/band.py', source: 'from . import util\n'},
    ];
    const result = await client.importScripts({files});
    expect(result.scripts[0]?.status).toBe('created');
    expect(calls[0]?.url).toBe('http://engine.test/v1/scripts/import');
    expect(calls[0]?.init.method).toBe('POST');
    expect(JSON.parse(String(calls[0]?.init.body))).toEqual({files});
    expect(calls[0]?.init.headers).toMatchObject({
      Authorization: 'Bearer tok',
    });
  });

  it('surfaces a disabled runtime as a contract ApiError', async () => {
    const {client} = clientAnswering(501, {
      code: 'UNSUPPORTED',
      message: 'Python runtime is disabled',
      trace_id: 't',
      retryable: false,
      field_errors: [],
    });
    await expect(
      client.importScripts({files: [{path: 'a.py', source: ''}]})
    ).rejects.toBeInstanceOf(ApiError);
  });
});
