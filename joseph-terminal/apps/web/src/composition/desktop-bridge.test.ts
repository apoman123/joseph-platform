/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Tests for the desktop shell bridge: detection, the
 * arguments each command sends, answer checks and error handling.
 */

import {describe, expect, it, vi} from 'vitest';
import {
  DesktopBridge,
  DesktopCommandError,
  detectDesktopBridge,
  readDesktopAgentStatus,
  readDesktopInfo,
  type DesktopAgentStatus,
  type DesktopInfo,
  type DesktopInvoke,
} from './desktop-bridge';

/** Desktop facts the shell injects on Linux. */
const INFO: DesktopInfo = {
  platform: 'linux',
  version: '0.5.0',
  primary_modifier: 'Ctrl',
  keeps_browser_reserved_keys: true,
};

/** Agent status the shell answers with. */
const AGENT_STATUS: DesktopAgentStatus = {
  enabled: true,
  kind: 'claude',
  hermes_profile: null,
  binary: null,
  timeout_secs: 300,
};

/**
 * Builds a bridge over a recorded transport.
 * @param answer Returns each command's result (or throws).
 * @return Bridge and the recorded transport.
 */
function bridgeAnswering(answer: (command: string) => unknown): {
  bridge: DesktopBridge;
  invoke: ReturnType<typeof vi.fn<DesktopInvoke>>;
} {
  const invoke = vi.fn<DesktopInvoke>(async command => answer(command));
  return {bridge: new DesktopBridge(INFO, invoke), invoke};
}

describe('detectDesktopBridge', () => {
  it('returns null in a browser and during server rendering', () => {
    expect(detectDesktopBridge()).toBeNull();
    expect(detectDesktopBridge(undefined)).toBeNull();
    expect(detectDesktopBridge({})).toBeNull();
  });

  it('needs both the desktop marker and the Tauri API', () => {
    const invoke = vi.fn();
    expect(detectDesktopBridge({__JOSEPH_DESKTOP__: INFO})).toBeNull();
    expect(
      detectDesktopBridge({__TAURI__: {core: {invoke}}, __JOSEPH_DESKTOP__: 1})
    ).toBeNull();
    expect(
      detectDesktopBridge({__JOSEPH_DESKTOP__: INFO, __TAURI__: {core: {}}})
    ).toBeNull();
    expect(
      detectDesktopBridge({__JOSEPH_DESKTOP__: INFO, __TAURI__: null})
    ).toBeNull();
    const bridge = detectDesktopBridge({
      __JOSEPH_DESKTOP__: Object.freeze({...INFO}),
      __TAURI__: {core: {invoke}},
    });
    expect(bridge?.info).toEqual(INFO);
  });

  it('calls the global Tauri invoke on its core object', async () => {
    const core = {
      /**
       * Answers with whether it was called on `core`.
       * @param command Command name.
       * @return Command name and receiver check.
       */
      invoke(command: string): Promise<string> {
        return Promise.resolve(this === core ? `${command}:bound` : 'unbound');
      },
    };
    const spy = vi.spyOn(core, 'invoke');
    const bridge = detectDesktopBridge({
      __JOSEPH_DESKTOP__: INFO,
      __TAURI__: {core},
    });
    await expect(bridge?.exportWorkspace('{}')).resolves.toBe(
      'workspace_export:bound'
    );
    expect(spy).toHaveBeenCalledWith('workspace_export', {text: '{}'});
  });

  it('turns a synchronous throw of the Tauri API into a command error', async () => {
    const bridge = detectDesktopBridge({
      __JOSEPH_DESKTOP__: INFO,
      __TAURI__: {
        core: {
          invoke: () => {
            throw new Error('IPC is not ready');
          },
        },
      },
    });
    await expect(bridge?.importWorkspace()).rejects.toThrow('IPC is not ready');
  });
});

describe('readDesktopInfo', () => {
  it('accepts the three platforms and refuses malformed markers', () => {
    expect(readDesktopInfo({...INFO, platform: 'macos'})?.platform).toBe(
      'macos'
    );
    expect(readDesktopInfo({...INFO, platform: 'windows'})?.platform).toBe(
      'windows'
    );
    expect(readDesktopInfo({...INFO, platform: 'android'})).toBeNull();
    expect(readDesktopInfo({...INFO, version: 5})).toBeNull();
    expect(readDesktopInfo({...INFO, primary_modifier: 'Meta'})).toBeNull();
    expect(
      readDesktopInfo({...INFO, keeps_browser_reserved_keys: 'yes'})
    ).toBeNull();
    expect(readDesktopInfo(null)).toBeNull();
    expect(readDesktopInfo('linux')).toBeNull();
  });
});

describe('readDesktopAgentStatus', () => {
  it('accepts the three backends and refuses malformed answers', () => {
    expect(readDesktopAgentStatus({...AGENT_STATUS, kind: 'codex'})?.kind).toBe(
      'codex'
    );
    expect(
      readDesktopAgentStatus({
        ...AGENT_STATUS,
        kind: 'hermes',
        hermes_profile: 'work',
        binary: '/opt/agent/bin/hermes',
        timeout_secs: 45,
      })
    ).toEqual({
      enabled: true,
      kind: 'hermes',
      hermes_profile: 'work',
      binary: '/opt/agent/bin/hermes',
      timeout_secs: 45,
    });
    // The desktop's own serde name is not the contract's.
    expect(
      readDesktopAgentStatus({...AGENT_STATUS, kind: 'claude_code'})
    ).toBeNull();
    expect(
      readDesktopAgentStatus({...AGENT_STATUS, enabled: 'yes'})
    ).toBeNull();
    expect(
      readDesktopAgentStatus({...AGENT_STATUS, hermes_profile: 5})
    ).toBeNull();
    expect(readDesktopAgentStatus({...AGENT_STATUS, binary: 5})).toBeNull();
    expect(
      readDesktopAgentStatus({...AGENT_STATUS, timeout_secs: '300'})
    ).toBeNull();
    expect(
      readDesktopAgentStatus({...AGENT_STATUS, timeout_secs: Number.NaN})
    ).toBeNull();
    // A missing key is malformed like a wrong one.
    expect(readDesktopAgentStatus({enabled: true, kind: 'claude'})).toBeNull();
    expect(readDesktopAgentStatus(null)).toBeNull();
    expect(readDesktopAgentStatus('status')).toBeNull();
  });
});

describe('DesktopBridge commands', () => {
  it('reads desktop_info', async () => {
    const {bridge, invoke} = bridgeAnswering(() => ({
      ...INFO,
      platform: 'macos',
      primary_modifier: 'Cmd',
    }));
    await expect(bridge.desktopInfo()).resolves.toEqual({
      ...INFO,
      platform: 'macos',
      primary_modifier: 'Cmd',
    });
    expect(invoke).toHaveBeenCalledWith('desktop_info');
  });

  it('reads agent_status', async () => {
    const {bridge, invoke} = bridgeAnswering(() => ({
      ...AGENT_STATUS,
      kind: 'hermes',
      hermes_profile: 'work',
    }));
    await expect(bridge.agentStatus()).resolves.toEqual({
      ...AGENT_STATUS,
      kind: 'hermes',
      hermes_profile: 'work',
    });
    expect(invoke).toHaveBeenCalledWith('agent_status');
  });

  it('refuses malformed agent statuses and refused commands', async () => {
    const malformed = bridgeAnswering(() => ({
      ...AGENT_STATUS,
      kind: 'claude_code',
    }));
    await expect(malformed.bridge.agentStatus()).rejects.toThrow(
      'unexpected answer'
    );
    const refused = bridgeAnswering(() => {
      // eslint-disable-next-line @typescript-eslint/only-throw-error -- Tauri rejects with the command's error string.
      throw 'agent_status is not allowed';
    });
    await expect(refused.bridge.agentStatus()).rejects.toMatchObject({
      command: 'agent_status',
      message: 'agent_status is not allowed',
    });
  });

  it('sends kind and origin for session token commands', async () => {
    const {bridge, invoke} = bridgeAnswering(command =>
      command === 'session_token_get' ? 'tok' : null
    );
    const origin = 'https://market.example';
    await expect(bridge.getSessionToken('market', origin)).resolves.toBe('tok');
    await bridge.setSessionToken('execution', origin, 'secret-value');
    await bridge.clearSessionToken('execution', origin);
    expect(invoke.mock.calls).toEqual([
      ['session_token_get', {kind: 'market', origin}],
      ['session_token_set', {kind: 'execution', origin, token: 'secret-value'}],
      ['session_token_clear', {kind: 'execution', origin}],
    ]);
  });

  it('returns null when no session token is stored', async () => {
    const {bridge} = bridgeAnswering(() => null);
    await expect(
      bridge.getSessionToken('market', 'http://localhost:8000')
    ).resolves.toBeNull();
  });

  it('reads the chosen workspace file or null when cancelled', async () => {
    const answers: unknown[] = [{format: 2, text: '{"format":1}'}, null];
    const {bridge, invoke} = bridgeAnswering(() => answers.shift());
    await expect(bridge.importWorkspace()).resolves.toEqual({
      format: 2,
      text: '{"format":1}',
    });
    await expect(bridge.importWorkspace()).resolves.toBeNull();
    expect(invoke).toHaveBeenCalledWith('workspace_import');
  });

  it('sends the export text and the suggested file name', async () => {
    const answers: unknown[] = ['/home/me/ws.json', null];
    const {bridge, invoke} = bridgeAnswering(() => answers.shift());
    await expect(
      bridge.exportWorkspace('{"a":1}', 'joseph-workspace.json')
    ).resolves.toBe('/home/me/ws.json');
    await expect(bridge.exportWorkspace('{"a":1}')).resolves.toBeNull();
    expect(invoke.mock.calls).toEqual([
      [
        'workspace_export',
        {text: '{"a":1}', fileName: 'joseph-workspace.json'},
      ],
      ['workspace_export', {text: '{"a":1}'}],
    ]);
  });

  it('rejects with the shell error string as a DesktopCommandError', async () => {
    const {bridge} = bridgeAnswering(() => {
      // eslint-disable-next-line @typescript-eslint/only-throw-error -- Tauri rejects with the command's error string.
      throw 'OS keychain is unavailable';
    });
    const failure = bridge.getSessionToken('market', 'https://m.example');
    await expect(failure).rejects.toBeInstanceOf(DesktopCommandError);
    await expect(failure).rejects.toMatchObject({
      command: 'session_token_get',
      message: 'OS keychain is unavailable',
    });
  });

  it('describes rejections without a reason', async () => {
    const {bridge} = bridgeAnswering(() => {
      // eslint-disable-next-line @typescript-eslint/only-throw-error -- Models a rejection without a reason.
      throw undefined;
    });
    await expect(bridge.clearSessionToken('market', 'x')).rejects.toThrow(
      'The desktop app did not complete the request'
    );
  });

  it('refuses answers of the wrong shape', async () => {
    const {bridge} = bridgeAnswering(command =>
      command === 'workspace_import' ? {format: 3, text: ''} : 42
    );
    await expect(bridge.importWorkspace()).rejects.toThrow('unexpected answer');
    await expect(bridge.getSessionToken('market', 'x')).rejects.toThrow(
      'unexpected answer'
    );
    await expect(bridge.exportWorkspace('{}')).rejects.toThrow(
      'unexpected answer'
    );
    await expect(bridge.desktopInfo()).rejects.toThrow('unexpected answer');
    await expect(bridge.agentStatus()).rejects.toThrow('unexpected answer');
  });
});
