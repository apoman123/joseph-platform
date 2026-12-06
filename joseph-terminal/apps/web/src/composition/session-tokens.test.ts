/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Tests for session tokens: the browser keeps the development
 * token in memory only; the desktop app reads and writes the OS keychain
 * per engine origin, and the HTTP clients carry the right token.
 */

import {afterEach, beforeEach, describe, expect, it, vi} from 'vitest';
import {buildClients} from './clients';
import {DesktopBridge, type DesktopInvoke} from './desktop-bridge';
import type {TerminalConfig} from './env';
import {createSessionTokens, sessionOrigin} from './session-tokens';

/** Configuration with both engines and a development token. */
const CONFIG: TerminalConfig = {
  marketApiUrl: 'https://market.example:8443/api',
  marketWsUrl: 'wss://market.example:8443/api',
  executionApiUrl: 'http://127.0.0.1:9000',
  executionWsUrl: 'ws://127.0.0.1:9000',
  devToken: 'dev',
  demo: false,
};

const MARKET_ORIGIN = 'https://market.example:8443';
const EXECUTION_ORIGIN = 'http://127.0.0.1:9000';

/**
 * Builds a desktop bridge over a keychain held in a map.
 * @param keychain Stored tokens by `<kind>@<origin>`.
 * @param fail Reason every `session_token_get` rejects with, if any.
 * @return Bridge and the recorded transport.
 */
function keychainBridge(
  keychain: Map<string, string>,
  fail?: string
): {bridge: DesktopBridge; invoke: ReturnType<typeof vi.fn<DesktopInvoke>>} {
  const invoke = vi.fn<DesktopInvoke>(async (command, args) => {
    const key = `${String(args?.kind)}@${String(args?.origin)}`;
    switch (command) {
      case 'session_token_get':
        if (fail) throw new Error(fail);
        return keychain.get(key) ?? null;
      case 'session_token_set':
        keychain.set(key, String(args?.token));
        return null;
      case 'session_token_clear':
        keychain.delete(key);
        return null;
      default:
        throw new Error(`unexpected command ${command}`);
    }
  });
  const info = {
    platform: 'linux',
    version: '1',
    primary_modifier: 'Ctrl',
    keeps_browser_reserved_keys: true,
  } as const;
  return {bridge: new DesktopBridge(info, invoke), invoke};
}

describe('sessionOrigin', () => {
  it('keys tokens by http(s) origin only', () => {
    expect(sessionOrigin('https://market.example:8443/api/')).toBe(
      MARKET_ORIGIN
    );
    expect(sessionOrigin('http://LOCALHOST:80')).toBe('http://localhost');
    expect(sessionOrigin('ws://x.example')).toBeNull();
    expect(sessionOrigin('/api')).toBeNull();
    expect(sessionOrigin(null)).toBeNull();
  });
});

describe('browser session tokens', () => {
  beforeEach(() => {
    localStorage.clear();
  });

  it('serves the development token synchronously for both engines', () => {
    const tokens = createSessionTokens(CONFIG, {desktop: null});
    expect(tokens.storage).toBe('memory');
    expect(tokens.token('market')).toBe('dev');
    expect(tokens.provider('execution')()).toBe('dev');
  });

  it('keeps a saved token in memory, never in browser storage', async () => {
    const tokens = createSessionTokens(
      {...CONFIG, devToken: null},
      {
        desktop: null,
      }
    );
    expect(tokens.current('market')).toBeNull();
    await tokens.save('market', 'session');
    expect(tokens.token('market')).toBe('session');
    expect(tokens.current('execution')).toBeNull();
    expect(localStorage.length).toBe(0);
    expect(sessionStorage.length).toBe(0);
    await tokens.forget('market');
    expect(tokens.current('market')).toBeNull();
  });
});

describe('desktop session tokens', () => {
  it('reads each engine from the keychain before serving a token', async () => {
    const keychain = new Map([[`market@${MARKET_ORIGIN}`, 'kc-market']]);
    const {bridge, invoke} = keychainBridge(keychain);
    const tokens = createSessionTokens(CONFIG, {desktop: bridge});
    expect(tokens.storage).toBe('keychain');
    // Pending while the keychain is read; the development token meanwhile.
    const market = tokens.token('market');
    const execution = tokens.token('execution');
    expect(market).toBeInstanceOf(Promise);
    expect(execution).toBeInstanceOf(Promise);
    expect(tokens.current('market')).toBe('dev');
    await expect(market).resolves.toBe('kc-market');
    await expect(execution).resolves.toBe('dev');
    // Known afterwards: served without waiting.
    expect(tokens.token('market')).toBe('kc-market');
    expect(tokens.token('execution')).toBe('dev');
    expect(invoke.mock.calls).toEqual([
      ['session_token_get', {kind: 'market', origin: MARKET_ORIGIN}],
      ['session_token_get', {kind: 'execution', origin: EXECUTION_ORIGIN}],
    ]);
  });

  it('saves to and forgets from the keychain under the engine origin', async () => {
    const keychain = new Map<string, string>();
    const {bridge} = keychainBridge(keychain);
    const tokens = createSessionTokens(CONFIG, {desktop: bridge});
    await tokens.token('execution');
    await tokens.save('execution', 'kc-exec');
    expect(keychain.get(`execution@${EXECUTION_ORIGIN}`)).toBe('kc-exec');
    expect(tokens.token('execution')).toBe('kc-exec');
    await tokens.forget('execution');
    expect(keychain.size).toBe(0);
    expect(tokens.token('execution')).toBe('dev');
  });

  it('keeps a token saved while the startup read is pending', async () => {
    const keychain = new Map([[`market@${MARKET_ORIGIN}`, 'stale']]);
    const {bridge} = keychainBridge(keychain);
    const tokens = createSessionTokens(CONFIG, {desktop: bridge});
    const pending = tokens.token('market');
    await tokens.save('market', 'fresh');
    await expect(pending).resolves.toBe('fresh');
    expect(tokens.token('market')).toBe('fresh');
  });

  it('falls back to the development token and reports a keychain failure', async () => {
    const {bridge} = keychainBridge(new Map(), 'OS keychain is unavailable');
    const onError = vi.fn();
    const tokens = createSessionTokens(CONFIG, {desktop: bridge, onError});
    await expect(tokens.token('market')).resolves.toBe('dev');
    expect(onError).toHaveBeenCalledWith(
      'The market session token couldn’t be read from the OS keychain: OS keychain is unavailable.'
    );
  });

  it('skips engines without an http(s) URL', async () => {
    const {bridge, invoke} = keychainBridge(new Map());
    const tokens = createSessionTokens(
      {...CONFIG, executionApiUrl: null},
      {desktop: bridge}
    );
    expect(tokens.token('execution')).toBe('dev');
    await expect(tokens.save('execution', 't')).rejects.toThrow(
      'no http(s) URL'
    );
    await tokens.token('market');
    expect(invoke).toHaveBeenCalledTimes(1);
  });
});

describe('clients with session tokens', () => {
  afterEach(() => void vi.unstubAllGlobals());

  it('send the keychain token of each engine', async () => {
    const fetchImpl = vi.fn<typeof fetch>(
      async () => new Response('[]', {status: 200})
    );
    vi.stubGlobal('fetch', fetchImpl);
    const keychain = new Map([
      [`market@${MARKET_ORIGIN}`, 'kc-market'],
      [`execution@${EXECUTION_ORIGIN}`, 'kc-exec'],
    ]);
    const {bridge} = keychainBridge(keychain);
    const tokens = createSessionTokens(CONFIG, {desktop: bridge});
    const {clients} = buildClients(CONFIG, tokens);
    await clients.market.listVenues().catch(() => undefined);
    await clients.execution.listAccounts().catch(() => undefined);
    const auth = fetchImpl.mock.calls.map(([url, init]) => [
      new URL(String(url)).origin,
      // The transport passes a plain header object.
      (init?.headers as Record<string, string>).Authorization,
    ]);
    expect(auth).toEqual([
      [MARKET_ORIGIN, 'Bearer kc-market'],
      [EXECUTION_ORIGIN, 'Bearer kc-exec'],
    ]);
  });

  it('keep the development token in a browser', async () => {
    const fetchImpl = vi.fn<typeof fetch>(
      async () => new Response('[]', {status: 200})
    );
    vi.stubGlobal('fetch', fetchImpl);
    const {clients} = buildClients(CONFIG);
    await clients.execution.listAccounts().catch(() => undefined);
    const init = fetchImpl.mock.calls[0]?.[1];
    // The transport passes a plain header object.
    expect((init?.headers as Record<string, string>).Authorization).toBe(
      'Bearer dev'
    );
  });
});
