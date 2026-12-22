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
  AgentChatMessage,
  AgentChatState,
  AgentTurnOutcome,
} from '@joseph/contracts';
import {
  AGENT_EVENT_CHANNEL,
  AGENT_TURN_FAILED_CHANNEL,
  AGENT_TURN_FINISHED_CHANNEL,
  DesktopBridge,
  DesktopCommandError,
  detectDesktopBridge,
  readDesktopAgentEvent,
  readDesktopAgentEventPayload,
  readDesktopChatState,
  readDesktopSendReceipt,
  readDesktopTurnFailedPayload,
  readDesktopTurnFinishedPayload,
  readDesktopTurnOutcome,
  readDesktopAgentStatus,
  readDesktopInfo,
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
