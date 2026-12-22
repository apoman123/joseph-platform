/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Tests for the desktop shell bridge: detection, the
 * arguments each command sends, answer checks and error handling, the
 * agent chat session commands and their event-channel subscription.
 */

import {describe, expect, it, vi} from 'vitest';
import type {
  AgentAcpChatState,
  AgentAcpMessage,
  AgentAcpPolicy,
  AgentAcpStatus,
  AgentAcpTurnReceipt,
  AgentChatMessage,
  AgentChatState,
  AgentTurnOutcome,
} from '@joseph/contracts';
import {
  ACP_INFO_CHANNEL,
  ACP_PERMISSION_REQUEST_CHANNEL,
  ACP_PERMISSION_RESOLVED_CHANNEL,
  ACP_SERVER_CHANNEL,
  ACP_SESSION_CHANNEL,
  AGENT_EVENT_CHANNEL,
  AGENT_TURN_FAILED_CHANNEL,
  AGENT_TURN_FINISHED_CHANNEL,
  DesktopBridge,
  DesktopCommandError,
  detectDesktopBridge,
  readDesktopAcpChatState,
  readDesktopAcpInfoPayload,
  readDesktopAcpInfoUpdate,
  readDesktopAcpPermissionRequest,
  readDesktopAcpPermissionRequestPayload,
  readDesktopAcpPermissionResolvedPayload,
  readDesktopAcpPolicy,
  readDesktopAcpResolution,
  readDesktopAcpServerEvent,
  readDesktopAcpServerPayload,
  readDesktopAcpSessionPayload,
  readDesktopAcpStatus,
  readDesktopAcpTurnReceipt,
  readDesktopAgentEvent,
  readDesktopAgentEventPayload,
  readDesktopAgentStatus,
  readDesktopChatState,
  readDesktopInfo,
  readDesktopSendReceipt,
  readDesktopTurnFailedPayload,
  readDesktopTurnFinishedPayload,
  readDesktopTurnOutcome,
  type DesktopAgentStatus,
  type DesktopEventApi,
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

/** Chat state the shell answers with. */
const CHAT_STATE: AgentChatState = {
  name: 'joseph-terminal-panel',
  phase: 'idle',
  queued: 0,
  cli_session_id: null,
  turns: 0,
  workdir: '/home/me/.local/share/joseph/agent-sessions/terminal-panel',
};

/** The terminal result record the shell answers with. */
const RESULT = {
  session_id: 'ses-1',
  exit_code: 0,
  text: 'done',
  tokens: {input: 10, output: 5, total: 15, cache_read: 2, cache_write: 1},
  duration_ms: 120,
  error: null,
  num_turns: null,
  replay_gap: false,
};

/** Turn outcome the shell answers with. */
const OUTCOME: AgentTurnOutcome = {
  events: [],
  result: null,
  exit_code: 0,
  stderr: '',
  truncated: false,
  ignored_events: 0,
  stopped: false,
  pre_session_failure: null,
};

/**
 * Builds a bridge over a recorded transport and a fake event API.
 * @param answer Returns each command's result (or throws).
 * @return Bridge, its recorded listeners and the transport.
 */
function chatBridge(answer: (command: string) => unknown): {
  bridge: DesktopBridge;
  listeners: Map<string, (payload: unknown) => void>;
  invoke: ReturnType<typeof vi.fn<DesktopInvoke>>;
} {
  const invoke = vi.fn<DesktopInvoke>(async command => answer(command));
  const listeners = new Map<string, (payload: unknown) => void>();
  const events: DesktopEventApi = {
    listen: async (channel, handler) => {
      listeners.set(channel, handler);
      return () => {
        listeners.delete(channel);
      };
    },
  };
  return {
    bridge: new DesktopBridge(INFO, invoke, events),
    listeners,
    invoke,
  };
}

describe('desktop agent chat readers', () => {
  it('reads a chat state snapshot and refuses malformed ones', () => {
    expect(
      readDesktopChatState({...CHAT_STATE, phase: 'running'})
    ).toMatchObject({phase: 'running'});
    expect(
      readDesktopChatState({...CHAT_STATE, cli_session_id: 'ses-1'})
    ).toMatchObject({cli_session_id: 'ses-1'});
    expect(readDesktopChatState({...CHAT_STATE, phase: 'busy'})).toBeNull();
    expect(readDesktopChatState({...CHAT_STATE, queued: -1})).toBeNull();
    expect(readDesktopChatState({...CHAT_STATE, queued: 1.5})).toBeNull();
    expect(readDesktopChatState({...CHAT_STATE, turns: '2'})).toBeNull();
    expect(readDesktopChatState({...CHAT_STATE, workdir: 5})).toBeNull();
    // A missing key is malformed like a wrong one.
    expect(readDesktopChatState({name: 'joseph-x'})).toBeNull();
    expect(readDesktopChatState(null)).toBeNull();
  });

  it('reads a send receipt and refuses malformed ones', () => {
    expect(
      readDesktopSendReceipt({receipt: 'ran', outcome: {...OUTCOME}})
    ).toMatchObject({receipt: 'ran'});
    expect(readDesktopSendReceipt({receipt: 'queued', position: 2})).toEqual({
      receipt: 'queued',
      position: 2,
    });
    expect(
      readDesktopSendReceipt({receipt: 'queued', position: '2'})
    ).toBeNull();
    expect(readDesktopSendReceipt({receipt: 'queued'})).toBeNull();
    expect(readDesktopSendReceipt({receipt: 'maybe'})).toBeNull();
    expect(readDesktopSendReceipt({receipt: 'ran'})).toBeNull();
    expect(readDesktopSendReceipt(null)).toBeNull();
  });

  it('reads all five agent event variants and refuses malformed ones', () => {
    expect(readDesktopAgentEvent({TextDelta: 'hi'})).toEqual({
      TextDelta: 'hi',
    });
    expect(
      readDesktopAgentEvent({Init: {model: null, session_id: 'ses-1'}})
    ).toEqual({Init: {model: null, session_id: 'ses-1'}});
    expect(
      readDesktopAgentEvent({
        ToolUse: {name: 'shell', call_id: 'c1', input: {command: 'ls'}},
      })
    ).toMatchObject({ToolUse: {name: 'shell', input: {command: 'ls'}}});
    expect(
      readDesktopAgentEvent({
        ToolResult: {
          name: null,
          call_id: null,
          output: 'boom',
          duration_ms: null,
          is_error: true,
        },
      })
    ).toMatchObject({ToolResult: {is_error: true}});
    expect(readDesktopAgentEvent({Result: {...RESULT}})).toMatchObject({
      Result: {text: 'done'},
    });
    // Malformed: several keys, an unknown variant, wrong payload types.
    expect(readDesktopAgentEvent({TextDelta: 'hi', Init: null})).toBeNull();
    expect(readDesktopAgentEvent({Carrier: 'pigeon'})).toBeNull();
    expect(readDesktopAgentEvent({TextDelta: 5})).toBeNull();
    expect(readDesktopAgentEvent({Init: {model: 'm'}})).toBeNull();
    expect(readDesktopAgentEvent({ToolUse: {name: 'shell'}})).toBeNull();
    expect(
      readDesktopAgentEvent({
        ToolUse: {name: 'shell', call_id: null, input: ['x']},
      })
    ).toBeNull();
    expect(
      readDesktopAgentEvent({
        ToolResult: {
          name: null,
          call_id: null,
          output: null,
          duration_ms: null,
          is_error: 'yes',
        },
      })
    ).toBeNull();
    expect(readDesktopAgentEvent(null)).toBeNull();
  });

  it('reads a turn outcome and refuses malformed ones', () => {
    expect(
      readDesktopTurnOutcome({
        ...OUTCOME,
        events: [{TextDelta: 'hi'}, {Result: {...RESULT}}],
        result: {...RESULT},
      })
    ).toMatchObject({exit_code: 0});
    expect(
      readDesktopTurnOutcome({...OUTCOME, events: [{TextDelta: 5}]})
    ).toBeNull();
    expect(readDesktopTurnOutcome({...OUTCOME, events: {}})).toBeNull();
    expect(readDesktopTurnOutcome({...OUTCOME, stderr: 5})).toBeNull();
    expect(readDesktopTurnOutcome({...OUTCOME, ignored_events: -1})).toBeNull();
    expect(
      readDesktopTurnOutcome({...OUTCOME, pre_session_failure: 5})
    ).toBeNull();
    expect(readDesktopTurnOutcome(null)).toBeNull();
  });

  it('reads the event payloads and refuses malformed ones', () => {
    expect(
      readDesktopAgentEventPayload({chat_id: 't-1', event: {TextDelta: 'hi'}})
    ).toEqual({chatId: 't-1', event: {TextDelta: 'hi'}});
    expect(readDesktopAgentEventPayload({chat_id: 't-1'})).toBeNull();
    expect(
      readDesktopTurnFinishedPayload({chat_id: 't-1', outcome: {...OUTCOME}})
    ).toMatchObject({chatId: 't-1'});
    expect(
      readDesktopTurnFinishedPayload({chat_id: 't-1', outcome: {}})
    ).toBeNull();
    expect(
      readDesktopTurnFailedPayload({chat_id: 't-1', error: 'gone'})
    ).toEqual({chatId: 't-1', error: 'gone'});
    expect(readDesktopTurnFailedPayload({chat_id: 't-1'})).toBeNull();
  });
});

describe('DesktopBridge chat session commands', () => {
  it('sends the chat id and prompt to the session commands', async () => {
    const invoke = vi.fn<DesktopInvoke>(async command => {
      if (command === 'agent_session_start') return {...CHAT_STATE};
      if (command === 'agent_session_send') {
        return {receipt: 'ran', outcome: {...OUTCOME}};
      }
      if (command === 'agent_session_stop') return true;
      return {...CHAT_STATE, phase: 'running'};
    });
    const bridge = new DesktopBridge(INFO, invoke);
    await expect(bridge.agentSessionStart('t-1')).resolves.toMatchObject({
      name: 'joseph-terminal-panel',
    });
    await expect(
      bridge.agentSessionSend('t-1', 'hello')
    ).resolves.toMatchObject({receipt: 'ran'});
    await expect(bridge.agentSessionStop('t-1')).resolves.toBe(true);
    await expect(bridge.agentSessionState('t-1')).resolves.toMatchObject({
      phase: 'running',
    });
    expect(invoke.mock.calls).toEqual([
      ['agent_session_start', {chatId: 't-1'}],
      ['agent_session_send', {chatId: 't-1', prompt: 'hello'}],
      ['agent_session_stop', {chatId: 't-1'}],
      ['agent_session_state', {chatId: 't-1'}],
    ]);
  });

  it('passes through a null state for a chat that never started', async () => {
    const {bridge} = chatBridge(() => null);
    await expect(bridge.agentSessionState('t-1')).resolves.toBeNull();
  });

  it('refuses malformed session answers and refused commands', async () => {
    const malformed = chatBridge(() => ({...CHAT_STATE, phase: 'busy'}));
    await expect(malformed.bridge.agentSessionStart('t-1')).rejects.toThrow(
      'unexpected answer'
    );
    const badStop = chatBridge(() => 'yes');
    await expect(badStop.bridge.agentSessionStop('t-1')).rejects.toThrow(
      'unexpected answer'
    );
    const badReceipt = chatBridge(() => ({receipt: 'maybe'}));
    await expect(
      badReceipt.bridge.agentSessionSend('t-1', 'hi')
    ).rejects.toThrow('unexpected answer');
    const refused = chatBridge(() => {
      // eslint-disable-next-line @typescript-eslint/only-throw-error -- Tauri rejects with the command's error string.
      throw 'agent_session_send is not allowed';
    });
    await expect(
      refused.bridge.agentSessionSend('t-1', 'hi')
    ).rejects.toMatchObject({
      command: 'agent_session_send',
      message: 'agent_session_send is not allowed',
    });
  });
});

describe('DesktopBridge.subscribeAgentChat', () => {
  it('refuses honestly without the event API', async () => {
    const bridge = new DesktopBridge(INFO, async () => null);
    await expect(
      bridge.subscribeAgentChat(() => undefined)
    ).rejects.toBeInstanceOf(DesktopCommandError);
  });

  it('delivers parsed messages from the three channels and drops malformed frames', async () => {
    const {bridge, listeners} = chatBridge(() => null);
    const received: Array<[string, AgentChatMessage]> = [];
    const dispose = await bridge.subscribeAgentChat((chatId, message) =>
      received.push([chatId, message])
    );
    expect([...listeners.keys()]).toEqual([
      AGENT_EVENT_CHANNEL,
      AGENT_TURN_FINISHED_CHANNEL,
      AGENT_TURN_FAILED_CHANNEL,
    ]);
    listeners.get(AGENT_EVENT_CHANNEL)?.({
      chat_id: 't-1',
      event: {TextDelta: 'hi'},
    });
    // A malformed frame is dropped rather than guessed.
    listeners.get(AGENT_EVENT_CHANNEL)?.({chat_id: 't-1'});
    listeners.get(AGENT_TURN_FINISHED_CHANNEL)?.({
      chat_id: 't-1',
      outcome: {...OUTCOME},
    });
    listeners.get(AGENT_TURN_FAILED_CHANNEL)?.({
      chat_id: 't-1',
      error: 'gone',
    });
    expect(received).toEqual([
      ['t-1', {kind: 'event', event: {TextDelta: 'hi'}}],
      ['t-1', {kind: 'turn-finished', outcome: {...OUTCOME}}],
      ['t-1', {kind: 'turn-failed', error: 'gone'}],
    ]);
    dispose();
    expect(listeners.size).toBe(0);
  });

  it('leaves no listeners behind when a subscription fails', async () => {
    const listeners = new Map<string, (payload: unknown) => void>();
    const events: DesktopEventApi = {
      listen: async (channel, handler) => {
        if (channel === AGENT_TURN_FINISHED_CHANNEL) {
          throw new Error('ipc busy');
        }
        listeners.set(channel, handler);
        return () => {
          listeners.delete(channel);
        };
      },
    };
    const bridge = new DesktopBridge(INFO, async () => null, events);
    await expect(bridge.subscribeAgentChat(() => undefined)).rejects.toThrow(
      'ipc busy'
    );
    expect(listeners.size).toBe(0);
  });

  it('detects the event API and unwraps the Tauri event payload', async () => {
    const rawHandlers: Array<(event: {payload?: unknown}) => void> = [];
    const bridge = detectDesktopBridge({
      __JOSEPH_DESKTOP__: INFO,
      __TAURI__: {
        core: {invoke: async () => null},
        event: {
          listen: async (
            _channel: string,
            handler: (event: {payload?: unknown}) => void
          ) => {
            rawHandlers.push(handler);
            return () => undefined;
          },
        },
      },
    });
    const received: AgentChatMessage[] = [];
    const dispose = await bridge?.subscribeAgentChat((_chatId, message) =>
      received.push(message)
    );
    expect(rawHandlers.length).toBe(3);
    rawHandlers[0]?.({payload: {chat_id: 't-1', event: {TextDelta: 'hi'}}});
    // An event object without a payload is dropped, not guessed.
    rawHandlers[0]?.({});
    expect(received).toEqual([{kind: 'event', event: {TextDelta: 'hi'}}]);
    dispose?.();
  });
});

/** The ACP chat state snapshot the shell answers with. */
const ACP_STATE: AgentAcpChatState = {
  chat_id: 'terminal-acp',
  session_id: 'ses-acp-1',
  workdir: '/home/me/.local/share/joseph/agent-sessions/terminal-acp',
  phase: 'idle',
  mode: null,
  prompts_in_flight: 0,
  pending_permissions: 0,
  turns: 0,
  ignored_updates: 0,
  server_generation: 1,
  reattached: false,
};

/** The approval ask the shell delivers. */
const ACP_REQUEST = {
  request_id: 7,
  session_id: 'ses-acp-1',
  tool_call_id: 'perm-check-1',
  kind: 'execute',
  title: 'Run a command',
  command: 'rm -rf /tmp/demo && echo done',
  description: 'The agent wants to remove a scratch folder.',
  raw_input: {
    command: 'rm -rf /tmp/demo && echo done',
    description: 'The agent wants to remove a scratch folder.',
  },
  options: [
    {option_id: 'allow_once', kind: 'allow_once', name: 'Allow once'},
    {option_id: 'deny', kind: 'reject_once', name: 'Deny'},
  ],
};

/** The read-only ACP status the shell answers with. */
const ACP_STATUS: AgentAcpStatus = {
  enabled: true,
  kind: 'hermes',
  hermes_profile: 'night-desk',
  server_running: true,
  server_generation: 2,
  agent: {name: 'hermes-agent', version: '1.0.8', protocol_version: 1},
  chats: ['terminal-acp'],
  stderr_tail: '',
};

/** The turn receipt the shell answers with. */
const ACP_RECEIPT: AgentAcpTurnReceipt = {
  stop_reason: 'end_turn',
  usage: {input: 10, output: 5, total: 15, cache_read: 2, cache_write: 1},
};

/** The approvals policy the shell answers with. */
const ACP_POLICY: AgentAcpPolicy = {
  profile: 'night-desk',
  config_path: '/home/me/.hermes/profiles/night-desk/config.yaml',
  found: true,
  mode: 'smart',
  timeout_secs: 60,
  single_query_mode: 'approve',
  cron_mode: null,
  unattended_mode: null,
  deny_globs: ['rm -rf /'],
  read_error: null,
};

describe('desktop ACP readers', () => {
  it('reads an approval request and refuses malformed ones', () => {
    expect(readDesktopAcpPermissionRequest({...ACP_REQUEST})).toMatchObject({
      request_id: 7,
      command: 'rm -rf /tmp/demo && echo done',
    });
    // The full command stays verbatim, even when long.
    const long = 'x'.repeat(5000);
    expect(
      readDesktopAcpPermissionRequest({...ACP_REQUEST, command: long})?.command
    ).toBe(long);
    expect(
      readDesktopAcpPermissionRequest({...ACP_REQUEST, command: null})
    ).toMatchObject({command: null});
    expect(
      readDesktopAcpPermissionRequest({...ACP_REQUEST, raw_input: null})
    ).toMatchObject({raw_input: null});
    // Malformed: a non-object raw input, an empty or malformed option
    // set, wrong payload types, a missing key.
    expect(
      readDesktopAcpPermissionRequest({...ACP_REQUEST, raw_input: ['x']})
    ).toBeNull();
    expect(
      readDesktopAcpPermissionRequest({...ACP_REQUEST, raw_input: 'ls'})
    ).toBeNull();
    expect(
      readDesktopAcpPermissionRequest({...ACP_REQUEST, options: []})
    ).toBeNull();
    expect(
      readDesktopAcpPermissionRequest({
        ...ACP_REQUEST,
        options: [{option_id: 'deny', kind: 'reject_once'}],
      })
    ).toBeNull();
    expect(
      readDesktopAcpPermissionRequest({...ACP_REQUEST, options: 'deny'})
    ).toBeNull();
    expect(
      readDesktopAcpPermissionRequest({...ACP_REQUEST, request_id: 1.5})
    ).toBeNull();
    expect(
      readDesktopAcpPermissionRequest({...ACP_REQUEST, command: 5})
    ).toBeNull();
    const {command: _command, ...rest} = ACP_REQUEST;
    expect(readDesktopAcpPermissionRequest(rest)).toBeNull();
    expect(readDesktopAcpPermissionRequest(null)).toBeNull();
  });

  it('reads an approval resolution and refuses malformed ones', () => {
    expect(readDesktopAcpResolution({by: 'user', option_id: 'deny'})).toEqual({
      by: 'user',
      option_id: 'deny',
    });
    expect(readDesktopAcpResolution({by: 'timeout'})).toEqual({
      by: 'timeout',
    });
    expect(readDesktopAcpResolution({by: 'server_gone'})).toEqual({
      by: 'server_gone',
    });
    expect(readDesktopAcpResolution({by: 'unmapped_session'})).toEqual({
      by: 'unmapped_session',
    });
    // Malformed: the user variant without its option, an unknown tag.
    expect(readDesktopAcpResolution({by: 'user'})).toBeNull();
    expect(readDesktopAcpResolution({by: 'user', option_id: 5})).toBeNull();
    expect(readDesktopAcpResolution({by: 'maybe'})).toBeNull();
    expect(readDesktopAcpResolution({option_id: 'deny'})).toBeNull();
    expect(readDesktopAcpResolution(null)).toBeNull();
  });

  it('reads an info update and refuses malformed ones', () => {
    expect(
      readDesktopAcpInfoUpdate({kind: 'usage', used: 10, size: 100, cost: null})
    ).toEqual({kind: 'usage', used: 10, size: 100, cost: null});
    expect(
      readDesktopAcpInfoUpdate({
        kind: 'plan',
        entries: [
          {content: 'step one', priority: 'high', status: 'in_progress'},
        ],
      })
    ).toMatchObject({kind: 'plan', entries: [{content: 'step one'}]});
    expect(
      readDesktopAcpInfoUpdate({
        kind: 'mode',
        current_mode_id: 'default',
        available_modes: [
          {id: 'default', name: 'Default', description: 'asks before edits'},
        ],
      })
    ).toMatchObject({kind: 'mode', current_mode_id: 'default'});
    // Malformed: an unknown tag, wrong field types, a missing key.
    expect(
      readDesktopAcpInfoUpdate({kind: 'usage', used: -1, size: 100, cost: null})
    ).toBeNull();
    expect(
      readDesktopAcpInfoUpdate({kind: 'usage', used: 10, size: 100})
    ).toBeNull();
    expect(
      readDesktopAcpInfoUpdate({
        kind: 'plan',
        entries: [{content: 'step', priority: 'high'}],
      })
    ).toBeNull();
    expect(readDesktopAcpInfoUpdate({kind: 'plan', entries: {}})).toBeNull();
    expect(
      readDesktopAcpInfoUpdate({kind: 'mode', current_mode_id: 5})
    ).toBeNull();
    expect(
      readDesktopAcpInfoUpdate({
        kind: 'mode',
        current_mode_id: 'default',
        available_modes: 'default',
      })
    ).toBeNull();
    expect(readDesktopAcpInfoUpdate({kind: 'weather'})).toBeNull();
    expect(readDesktopAcpInfoUpdate(null)).toBeNull();
  });

  it('reads a chat state snapshot and refuses malformed ones', () => {
    expect(
      readDesktopAcpChatState({...ACP_STATE, phase: 'awaiting_approval'})
    ).toMatchObject({phase: 'awaiting_approval'});
    expect(
      readDesktopAcpChatState({...ACP_STATE, mode: 'accept_edits'})
    ).toMatchObject({mode: 'accept_edits'});
    expect(readDesktopAcpChatState({...ACP_STATE, reattached: true})).toEqual({
      ...ACP_STATE,
      reattached: true,
    });
    // Malformed: an unknown phase, negative counts, wrong types.
    expect(readDesktopAcpChatState({...ACP_STATE, phase: 'busy'})).toBeNull();
    expect(readDesktopAcpChatState({...ACP_STATE, turns: -1})).toBeNull();
    expect(
      readDesktopAcpChatState({...ACP_STATE, pending_permissions: 1.5})
    ).toBeNull();
    expect(
      readDesktopAcpChatState({...ACP_STATE, reattached: 'yes'})
    ).toBeNull();
    expect(readDesktopAcpChatState({...ACP_STATE, workdir: 5})).toBeNull();
    const {session_id: _session, ...rest} = ACP_STATE;
    expect(readDesktopAcpChatState(rest)).toBeNull();
    expect(readDesktopAcpChatState(null)).toBeNull();
  });

  it('reads a turn receipt and refuses malformed ones', () => {
    expect(readDesktopAcpTurnReceipt({...ACP_RECEIPT})).toEqual({
      ...ACP_RECEIPT,
    });
    expect(
      readDesktopAcpTurnReceipt({stop_reason: 'cancelled', usage: null})
    ).toEqual({stop_reason: 'cancelled', usage: null});
    // Malformed: a missing stop reason, a malformed usage record.
    expect(readDesktopAcpTurnReceipt({usage: null})).toBeNull();
    expect(
      readDesktopAcpTurnReceipt({stop_reason: 'end_turn', usage: {input: -1}})
    ).toBeNull();
    expect(readDesktopAcpTurnReceipt(null)).toBeNull();
  });

  it('reads the read-only status and refuses malformed ones', () => {
    expect(readDesktopAcpStatus({...ACP_STATUS})).toEqual({...ACP_STATUS});
    expect(
      readDesktopAcpStatus({
        ...ACP_STATUS,
        kind: 'claude',
        hermes_profile: null,
      })
    ).toMatchObject({kind: 'claude'});
    expect(
      readDesktopAcpStatus({...ACP_STATUS, agent: null, server_running: false})
    ).toMatchObject({agent: null, server_running: false});
    // Malformed: an unknown backend, wrong payload types.
    expect(
      readDesktopAcpStatus({...ACP_STATUS, kind: 'claude_code'})
    ).toBeNull();
    expect(
      readDesktopAcpStatus({...ACP_STATUS, server_generation: -1})
    ).toBeNull();
    expect(readDesktopAcpStatus({...ACP_STATUS, chats: [5]})).toBeNull();
    expect(
      readDesktopAcpStatus({
        ...ACP_STATUS,
        agent: {name: 'hermes-agent', version: '1.0.8'},
      })
    ).toBeNull();
    expect(readDesktopAcpStatus(null)).toBeNull();
  });

  it('reads a server lifecycle event and refuses malformed ones', () => {
    expect(
      readDesktopAcpServerEvent({
        event: 'started',
        generation: 2,
        info: {name: 'hermes-agent', version: '1.0.8', protocol_version: 1},
      })
    ).toMatchObject({event: 'started', generation: 2});
    expect(
      readDesktopAcpServerEvent({event: 'gone', generation: 3, stderr: 'boom'})
    ).toEqual({event: 'gone', generation: 3, stderr: 'boom'});
    // Malformed: an unknown event, wrong payload types.
    expect(
      readDesktopAcpServerEvent({event: 'started', generation: 2})
    ).toBeNull();
    expect(
      readDesktopAcpServerEvent({
        event: 'started',
        generation: -1,
        info: {name: null, version: null, protocol_version: 1},
      })
    ).toBeNull();
    expect(
      readDesktopAcpServerEvent({event: 'gone', generation: 3})
    ).toBeNull();
    expect(readDesktopAcpServerEvent({event: 'maybe'})).toBeNull();
    expect(readDesktopAcpServerEvent(null)).toBeNull();
  });

  it('reads the approvals policy and refuses malformed ones', () => {
    expect(readDesktopAcpPolicy({...ACP_POLICY})).toEqual({...ACP_POLICY});
    expect(
      readDesktopAcpPolicy({
        ...ACP_POLICY,
        profile: null,
        mode: null,
        timeout_secs: null,
        found: false,
      })
    ).toMatchObject({found: false, mode: null});
    expect(
      readDesktopAcpPolicy({...ACP_POLICY, read_error: 'permission denied'})
    ).toMatchObject({read_error: 'permission denied'});
    // Malformed: wrong payload types, a missing key.
    expect(
      readDesktopAcpPolicy({...ACP_POLICY, timeout_secs: '60'})
    ).toBeNull();
    expect(readDesktopAcpPolicy({...ACP_POLICY, deny_globs: [5]})).toBeNull();
    expect(readDesktopAcpPolicy({...ACP_POLICY, found: 'yes'})).toBeNull();
    const {config_path: _config, ...rest} = ACP_POLICY;
    expect(readDesktopAcpPolicy(rest)).toBeNull();
    expect(readDesktopAcpPolicy(null)).toBeNull();
  });

  it('reads the event payloads and refuses malformed ones', () => {
    expect(
      readDesktopAcpPermissionRequestPayload({
        chat_id: 't-1',
        request: {...ACP_REQUEST},
      })
    ).toMatchObject({chatId: 't-1', request: {request_id: 7}});
    expect(readDesktopAcpPermissionRequestPayload({chat_id: 't-1'})).toBeNull();
    expect(
      readDesktopAcpPermissionRequestPayload({
        chat_id: 't-1',
        request: {...ACP_REQUEST, options: []},
      })
    ).toBeNull();
    expect(
      readDesktopAcpPermissionResolvedPayload({
        chat_id: 't-1',
        request_id: 7,
        resolution: {by: 'user', option_id: 'deny'},
      })
    ).toEqual({
      chatId: 't-1',
      requestId: 7,
      resolution: {by: 'user', option_id: 'deny'},
    });
    expect(
      readDesktopAcpPermissionResolvedPayload({
        chat_id: 't-1',
        request_id: 7,
        resolution: {by: 'maybe'},
      })
    ).toBeNull();
    expect(
      readDesktopAcpInfoPayload({
        chat_id: 't-1',
        update: {kind: 'usage', used: 10, size: 100, cost: null},
      })
    ).toMatchObject({chatId: 't-1', update: {kind: 'usage'}});
    expect(
      readDesktopAcpSessionPayload({chat_id: 't-1', state: {...ACP_STATE}})
    ).toMatchObject({chatId: 't-1', state: {chat_id: 'terminal-acp'}});
    expect(readDesktopAcpSessionPayload({chat_id: 't-1'})).toBeNull();
    // The server payload nests the lifecycle event; it carries no
    // chat id.
    expect(
      readDesktopAcpServerPayload({
        event: {
          event: 'started',
          generation: 2,
          info: {name: null, version: null, protocol_version: 1},
        },
      })
    ).toEqual({
      event: {
        event: 'started',
        generation: 2,
        info: {name: null, version: null, protocol_version: 1},
      },
    });
    expect(readDesktopAcpServerPayload({event: {event: 'maybe'}})).toBeNull();
    expect(readDesktopAcpServerPayload({})).toBeNull();
  });
});

describe('DesktopBridge ACP commands', () => {
  it('sends the documented arguments to the ACP commands', async () => {
    const invoke = vi.fn<DesktopInvoke>(async command => {
      if (command === 'agent_acp_status') return {...ACP_STATUS};
      if (command === 'agent_acp_start') return {...ACP_STATE};
      if (command === 'agent_acp_send') return {...ACP_RECEIPT};
      if (command === 'agent_acp_stop') return true;
      if (command === 'agent_acp_close') return true;
      if (command === 'agent_acp_set_mode') {
        return {...ACP_STATE, mode: 'accept_edits'};
      }
      if (command === 'agent_acp_policy') return {...ACP_POLICY};
      if (command === 'agent_permission_respond') return null;
      return null;
    });
    const bridge = new DesktopBridge(INFO, invoke);
    await expect(bridge.agentAcpStatus()).resolves.toMatchObject({
      kind: 'hermes',
    });
    await expect(bridge.agentAcpStart('t-1')).resolves.toMatchObject({
      chat_id: 'terminal-acp',
    });
    await expect(bridge.agentAcpSend('t-1', 'hello')).resolves.toMatchObject({
      stop_reason: 'end_turn',
    });
    await expect(bridge.agentAcpStop('t-1')).resolves.toBe(true);
    await expect(bridge.agentAcpClose('t-1')).resolves.toBe(true);
    await expect(
      bridge.agentAcpSetMode('t-1', 'accept_edits')
    ).resolves.toMatchObject({mode: 'accept_edits'});
    await expect(bridge.agentAcpPolicy()).resolves.toMatchObject({
      mode: 'smart',
    });
    await expect(
      bridge.agentPermissionRespond('t-1', 7, 'deny')
    ).resolves.toBeUndefined();
    expect(invoke.mock.calls).toEqual([
      ['agent_acp_status'],
      ['agent_acp_start', {chatId: 't-1'}],
      ['agent_acp_send', {chatId: 't-1', prompt: 'hello'}],
      ['agent_acp_stop', {chatId: 't-1'}],
      ['agent_acp_close', {chatId: 't-1'}],
      ['agent_acp_set_mode', {chatId: 't-1', modeId: 'accept_edits'}],
      ['agent_acp_policy'],
      [
        'agent_permission_respond',
        {chatId: 't-1', requestId: 7, optionId: 'deny'},
      ],
    ]);
  });

  it('passes through a null state for a chat that never started', async () => {
    const {bridge} = chatBridge(() => null);
    await expect(bridge.agentAcpState('t-1')).resolves.toBeNull();
  });

  it('refuses malformed ACP answers and refused commands', async () => {
    const malformed = chatBridge(() => ({...ACP_STATE, phase: 'busy'}));
    await expect(malformed.bridge.agentAcpStart('t-1')).rejects.toThrow(
      'unexpected answer'
    );
    const badStop = chatBridge(() => 'yes');
    await expect(badStop.bridge.agentAcpStop('t-1')).rejects.toThrow(
      'unexpected answer'
    );
    const badRespond = chatBridge(() => 'taken');
    await expect(
      badRespond.bridge.agentPermissionRespond('t-1', 7, 'deny')
    ).rejects.toThrow('unexpected answer');
    const badReceipt = chatBridge(() => ({stop_reason: 5}));
    await expect(badReceipt.bridge.agentAcpSend('t-1', 'hi')).rejects.toThrow(
      'unexpected answer'
    );
    const refused = chatBridge(() => {
      // eslint-disable-next-line @typescript-eslint/only-throw-error -- Tauri rejects with the command's error string.
      throw 'agent_acp_send is not allowed';
    });
    await expect(
      refused.bridge.agentAcpSend('t-1', 'hi')
    ).rejects.toMatchObject({
      command: 'agent_acp_send',
      message: 'agent_acp_send is not allowed',
    });
  });
});

describe('DesktopBridge.subscribeAgentAcp', () => {
  it('refuses honestly without the event API', async () => {
    const bridge = new DesktopBridge(INFO, async () => null);
    await expect(
      bridge.subscribeAgentAcp(() => undefined)
    ).rejects.toBeInstanceOf(DesktopCommandError);
  });

  it('delivers parsed messages from the six channels and drops malformed frames', async () => {
    const {bridge, listeners} = chatBridge(() => null);
    const received: Array<[string | null, AgentAcpMessage]> = [];
    const dispose = await bridge.subscribeAgentAcp((chatId, message) =>
      received.push([chatId, message])
    );
    expect([...listeners.keys()]).toEqual([
      AGENT_EVENT_CHANNEL,
      ACP_PERMISSION_REQUEST_CHANNEL,
      ACP_PERMISSION_RESOLVED_CHANNEL,
      ACP_INFO_CHANNEL,
      ACP_SESSION_CHANNEL,
      ACP_SERVER_CHANNEL,
    ]);
    // The ACP host reuses the agent-event channel for turn streams.
    listeners.get(AGENT_EVENT_CHANNEL)?.({
      chat_id: 't-1',
      event: {TextDelta: 'hi'},
    });
    listeners.get(ACP_PERMISSION_REQUEST_CHANNEL)?.({
      chat_id: 't-1',
      request: {...ACP_REQUEST},
    });
    listeners.get(ACP_PERMISSION_RESOLVED_CHANNEL)?.({
      chat_id: 't-1',
      request_id: 7,
      resolution: {by: 'user', option_id: 'deny'},
    });
    listeners.get(ACP_INFO_CHANNEL)?.({
      chat_id: 't-1',
      update: {kind: 'usage', used: 10, size: 100, cost: null},
    });
    listeners.get(ACP_SESSION_CHANNEL)?.({
      chat_id: 't-1',
      state: {...ACP_STATE},
    });
    // The server lifecycle carries no chat id.
    listeners.get(ACP_SERVER_CHANNEL)?.({
      event: {event: 'gone', generation: 2, stderr: 'boom'},
    });
    // A malformed frame is dropped rather than guessed.
    listeners.get(ACP_PERMISSION_REQUEST_CHANNEL)?.({chat_id: 't-1'});
    listeners.get(ACP_INFO_CHANNEL)?.({chat_id: 't-1', update: {kind: 'x'}});
    expect(received).toEqual([
      ['t-1', {kind: 'event', event: {TextDelta: 'hi'}}],
      [
        't-1',
        {
          kind: 'permission-request',
          request: {
            ...ACP_REQUEST,
            options: [
              {option_id: 'allow_once', kind: 'allow_once', name: 'Allow once'},
              {option_id: 'deny', kind: 'reject_once', name: 'Deny'},
            ],
          },
        },
      ],
      [
        't-1',
        {
          kind: 'permission-resolved',
          requestId: 7,
          resolution: {by: 'user', option_id: 'deny'},
        },
      ],
      [
        't-1',
        {
          kind: 'info',
          update: {kind: 'usage', used: 10, size: 100, cost: null},
        },
      ],
      ['t-1', {kind: 'session', state: {...ACP_STATE}}],
      [
        null,
        {kind: 'server', event: {event: 'gone', generation: 2, stderr: 'boom'}},
      ],
    ]);
    dispose();
    expect(listeners.size).toBe(0);
  });

  it('leaves no listeners behind when a subscription fails', async () => {
    const listeners = new Map<string, (payload: unknown) => void>();
    const events: DesktopEventApi = {
      listen: async (channel, handler) => {
        if (channel === ACP_INFO_CHANNEL) {
          throw new Error('ipc busy');
        }
        listeners.set(channel, handler);
        return () => {
          listeners.delete(channel);
        };
      },
    };
    const bridge = new DesktopBridge(INFO, async () => null, events);
    await expect(bridge.subscribeAgentAcp(() => undefined)).rejects.toThrow(
      'ipc busy'
    );
    expect(listeners.size).toBe(0);
  });
});
