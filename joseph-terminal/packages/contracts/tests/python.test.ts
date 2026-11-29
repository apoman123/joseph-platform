/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/** @fileoverview Tests for the managed-script client's import call. */

import {describe, expect, it, vi} from 'vitest';
import {ApiError} from '../src/client/http';
import type {ScriptBatchRun, ScriptImport} from '../src/generated/contracts';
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

/** Two independent study requests used to verify completion-order streaming. */
const BATCH: ScriptBatchRun = {
  instrument_id: 'mock:perp:BTCUSD',
  tf: '1m',
  limit: 10,
  runs: [{script_id: 'slow'}, {script_id: 'fast'}],
};

/**
 * Encodes one error entry as a complete NDJSON record.
 * @param index Original batch position.
 * @param scriptId Requested script identifier.
 * @return One indexed JSON record with a terminal newline.
 */
function record(index: number, scriptId: string): string {
  return (
    JSON.stringify({index, entry: {script_id: scriptId, error: 'Fixture'}}) +
    '\n'
  );
}

/**
 * Builds a study client around a supplied streaming HTTP response.
 * @param response Response returned by fetch.
 * @return HTTP client and its fetch spy for header/endpoint assertions.
 */
function streamAnswering(response: Response) {
  const fetchImpl = vi.fn(async () => response);
  const client = new PythonClient({
    baseUrl: 'http://engine.test',
    getToken: () => 'tok',
    fetchImpl,
  });
  return {client, fetchImpl};
}

describe('PythonClient progressive study batches', () => {
  it('preserves the ordinary JSON batch endpoint without a progress callback', async () => {
    const {client, calls} = clientAnswering(200, {
      results: [{script_id: 'slow', error: 'Fixture'}],
    });
    const result = await client.runBatch(BATCH);
    expect(result.results[0]?.script_id).toBe('slow');
    expect(calls[0]?.url).toBe('http://engine.test/v1/scripts/run-batch');
  });

  it('delivers a fast result while a slower study is still pending', async () => {
    const controls: Array<ReadableStreamDefaultController<Uint8Array>> = [];
    const body = new ReadableStream<Uint8Array>({
      start: controller => void controls.push(controller),
    });
    const {client, fetchImpl} = streamAnswering(new Response(body));
    const seen: number[] = [];
    const request = client.runBatch(
      BATCH,
      (_entry, index) => void seen.push(index)
    );
    const control = controls[0];
    if (!control) throw new Error('missing stream controller');
    control.enqueue(new TextEncoder().encode(record(1, 'fast')));
    await vi.waitFor(() => void expect(seen).toEqual([1]));
    control.enqueue(new TextEncoder().encode(record(0, 'slow')));
    control.close();
    const result = await request;
    expect(result.results.map(entry => entry.script_id)).toEqual([
      'slow',
      'fast',
    ]);
    expect(seen).toEqual([1, 0]);
    expect(fetchImpl).toHaveBeenCalledWith(
      'http://engine.test/v1/scripts/run-batch/stream',
      expect.objectContaining({
        headers: expect.objectContaining({Authorization: 'Bearer tok'}),
      })
    );
  });

  it('decodes fragmented UTF-8, blank lines and a final unterminated record', async () => {
    const data = new TextEncoder().encode(
      '\n' +
        record(1, 'fast').replace('Fixture', '錯誤') +
        record(0, 'slow').trim()
    );
    const body = new ReadableStream<Uint8Array>({
      start(controller) {
        for (let index = 0; index < data.length; index += 7) {
          controller.enqueue(data.slice(index, index + 7));
        }
        controller.close();
      },
    });
    const {client} = streamAnswering(new Response(body));
    const progress = vi.fn();
    const result = await client.runBatch(BATCH, progress);
    expect(result.results[1]?.error).toBe('錯誤');
    expect(progress).toHaveBeenCalledTimes(2);
  });

  it.each([
    ['duplicate', record(0, 'slow') + record(0, 'slow')],
    ['mismatched', record(0, 'wrong')],
    ['negative', record(-1, 'slow')],
    ['out of range', record(2, 'slow')],
    ['fractional', record(0.5, 'slow')],
    ['missing', record(1, 'fast')],
    ['invalid JSON', 'not json\n'],
  ])('rejects %s stream entries', async (_name, body) => {
    const {client} = streamAnswering(new Response(body));
    await expect(client.runBatch(BATCH, vi.fn())).rejects.toBeInstanceOf(Error);
  });

  it('preserves authenticated API failures and detects an absent body', async () => {
    const failed = streamAnswering(
      new Response(
        JSON.stringify({code: 'UNAUTHENTICATED', message: 'sign in'}),
        {status: 401}
      )
    );
    await expect(failed.client.runBatch(BATCH, vi.fn())).rejects.toBeInstanceOf(
      ApiError
    );
    const missing = streamAnswering(new Response(null));
    await expect(missing.client.runBatch(BATCH, vi.fn())).rejects.toThrow(
      'no stream'
    );
  });

  it('bounds incomplete and newline-terminated records', async () => {
    for (const suffix of ['', '\n']) {
      const {client} = streamAnswering(
        new Response('x'.repeat(20_000_001) + suffix)
      );
      await expect(client.runBatch(BATCH, vi.fn())).rejects.toThrow(
        'twenty MB'
      );
    }
  });
});
