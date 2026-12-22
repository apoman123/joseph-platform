/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Tests for the client bundle: the DEMO LIVE rehearsal
 * is opt-in through the page URL and DEMO-only, and the desktop bridge
 * wiring of the agent status and chat clients.
 */

import {afterEach, describe, expect, it, vi} from 'vitest';
import type {AgentChatMessage} from '@joseph/contracts';
import {
  buildClients,
  desktopAgentChatClient,
  desktopAgentStatusClient,
  demoLiveRehearsalRequested,
} from './clients';
import {
  AGENT_EVENT_CHANNEL,
  DesktopBridge,
  type DesktopAgentStatus,
  type DesktopEventApi,
  type DesktopInfo,
  type DesktopInvoke,
} from './desktop-bridge';
import type {TerminalConfig} from './env';

/** DEMO configuration (no backend). */
const DEMO_CONFIG: TerminalConfig = {
  marketApiUrl: null,
  marketWsUrl: null,
  executionApiUrl: null,
  executionWsUrl: null,
  devToken: null,
  demo: true,
};

/** Desktop facts for the bridge fixtures. */
const BRIDGE_INFO: DesktopInfo = {
  platform: 'linux',
  version: '0.5.0',
  primary_modifier: 'Ctrl',
  keeps_browser_reserved_keys: true,
};

/** Agent status the bridge answers with. */
const AGENT_STATUS: DesktopAgentStatus = {
  enabled: true,
  kind: 'claude',
  hermes_profile: null,
  binary: null,
  timeout_secs: 300,
};

/**
 * Builds a desktop bridge whose `agent_status` answers with `answer`.
 * @param answer The command's result (or a throw).
 * @return Bridge over the fake transport.
 */
function agentBridge(answer: (command: string) => unknown): DesktopBridge {
  const invoke = vi.fn<DesktopInvoke>(async command => answer(command));
  return new DesktopBridge(BRIDGE_INFO, invoke);
}

afterEach(() => {
  window.history.replaceState(null, '', '/');
});

/**
 * Returns whether the bundle's execution client lists a LIVE-capable
 * account.
 * @param config Configuration to build the clients from.
 * @return True when an account offers LIVE.
 */
async function offersLive(config: TerminalConfig): Promise<boolean> {
  const {accounts} =
    await buildClients(config).clients.execution.listAccounts();
  return accounts.some(a => a.modes.includes('LIVE'));
}

describe('DEMO live rehearsal opt-in', () => {
  it('reads only the explicit query parameter', () => {
    expect(demoLiveRehearsalRequested('?demo-live-rehearsal=1')).toBe(true);
    expect(demoLiveRehearsalRequested('?demo-live-rehearsal=0')).toBe(false);
    expect(demoLiveRehearsalRequested('?live=1')).toBe(false);
    expect(demoLiveRehearsalRequested('')).toBe(false);
  });

  it('keeps every DEMO account off LIVE unless the page opts in', async () => {
    expect(await offersLive(DEMO_CONFIG)).toBe(false);
    window.history.replaceState(null, '', '/?demo-live-rehearsal=1');
    expect(demoLiveRehearsalRequested()).toBe(true);
    expect(await offersLive(DEMO_CONFIG)).toBe(true);
  });

  it('ignores the opt-in with a configured execution engine', async () => {
    window.history.replaceState(null, '', '/?demo-live-rehearsal=1');
    const bundle = buildClients({
      ...DEMO_CONFIG,
      marketApiUrl: 'http://market.test',
      executionApiUrl: 'http://engine.test',
      demo: false,
    });
    expect(bundle.clients.demo).toBe(false);
    expect(bundle.capabilities).toContain('execution');
  });
});

describe('desktopAgentStatusClient', () => {
  it('maps a live bridge to a ready status per backend', async () => {
    const claude = desktopAgentStatusClient(
      agentBridge(() => ({...AGENT_STATUS}))
    );
    expect(await claude.readAgentStatus?.()).toMatchObject({
      state: 'ready',
      backend: 'claude',
      profile: null,
    });

    const codex = desktopAgentStatusClient(
      agentBridge(() => ({...AGENT_STATUS, kind: 'codex'}))
    );
    expect(await codex.readAgentStatus?.()).toMatchObject({
      state: 'ready',
      backend: 'codex',
      profile: null,
    });

    const hermes = desktopAgentStatusClient(
      agentBridge(() => ({
        ...AGENT_STATUS,
        kind: 'hermes',
        hermes_profile: 'work',
      }))
    );
    expect(await hermes.readAgentStatus?.()).toMatchObject({
      state: 'ready',
      backend: 'hermes',
      profile: {profile: 'work'},
    });

    // A null Hermes profile is the CLI's own default profile.
    const bare = desktopAgentStatusClient(
      agentBridge(() => ({...AGENT_STATUS, kind: 'hermes'}))
    );
    expect(await bare.readAgentStatus?.()).toMatchObject({
      state: 'ready',
      backend: 'hermes',
      profile: {profile: null},
    });
  });

  it('maps a turned-off bridge to bridge-off', async () => {
    const client = desktopAgentStatusClient(
      agentBridge(() => ({...AGENT_STATUS, enabled: false}))
    );
    expect(await client.readAgentStatus?.()).toEqual({
      state: 'unavailable',
      reason: 'bridge-off',
      detail: null,
      checked_at_ms: expect.any(Number),
    });
  });

  it('maps a refused or malformed read to bridge-disabled', async () => {
    const refused = desktopAgentStatusClient(
      agentBridge(() => {
        // eslint-disable-next-line @typescript-eslint/only-throw-error -- Tauri rejects with the command's error string.
        throw 'agent_status is not allowed';
      })
    );
    expect(await refused.readAgentStatus?.()).toMatchObject({
      state: 'unavailable',
      reason: 'bridge-disabled',
      detail: 'agent_status is not allowed',
    });

    // The bridge turns a malformed answer into a command error.
    const malformed = desktopAgentStatusClient(
      agentBridge(() => ({...AGENT_STATUS, kind: 'claude_code'}))
    );
    expect(await malformed.readAgentStatus?.()).toMatchObject({
      state: 'unavailable',
      reason: 'bridge-disabled',
      detail: expect.stringContaining('unexpected answer'),
    });
  });
});

describe('buildClients agent status wiring', () => {
  it('wires the client only when a desktop bridge exists', async () => {
    // A browser has no bridge: the panel keeps its fallbacks.
    expect(buildClients(DEMO_CONFIG).clients.agentStatus).toBeUndefined();

    // An injected bridge wires the read in both modes.
    const bridge = agentBridge(() => ({...AGENT_STATUS}));
    const demo = buildClients(DEMO_CONFIG, undefined, bridge);
    const wired = await demo.clients.agentStatus?.readAgentStatus?.();
    expect(wired).toMatchObject({state: 'ready', backend: 'claude'});

    const live = buildClients(
      {...DEMO_CONFIG, marketApiUrl: 'http://market.test', demo: false},
      undefined,
      bridge
    );
    const served = await live.clients.agentStatus?.readAgentStatus?.();
    expect(served).toMatchObject({state: 'ready'});
  });

  it('detects the bridge from the page marker', async () => {
    window.__JOSEPH_DESKTOP__ = BRIDGE_INFO;
    window.__TAURI__ = {core: {invoke: async () => ({...AGENT_STATUS})}};
    try {
      const detected = buildClients(DEMO_CONFIG);
      const status = await detected.clients.agentStatus?.readAgentStatus?.();
      expect(status).toMatchObject({state: 'ready', backend: 'claude'});
    } finally {
      delete window.__JOSEPH_DESKTOP__;
      delete window.__TAURI__;
    }
  });
});

/** Chat state the bridge answers with. */
const CHAT_STATE = {
  name: 'joseph-terminal-panel',
  phase: 'idle',
  queued: 0,
  cli_session_id: null,
  turns: 0,
  workdir: '/home/me/.local/share/joseph/agent-sessions/terminal-panel',
};

/** The empty turn outcome the bridge answers with. */
const OUTCOME = {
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
 * Builds a bridge that answers the session commands and exposes a fake
 * event API.
 * @return Bridge, its recorded listeners and the recorded invoke.
 */
function sessionBridge(): {
  bridge: DesktopBridge;
  listeners: Map<string, (payload: unknown) => void>;
  invoke: ReturnType<typeof vi.fn<DesktopInvoke>>;
} {
  const invoke = vi.fn<DesktopInvoke>(async command => {
    if (command === 'agent_session_start') return {...CHAT_STATE};
    if (command === 'agent_session_send') {
      return {receipt: 'ran', outcome: {...OUTCOME}};
    }
    if (command === 'agent_session_stop') return true;
    if (command === 'agent_session_state') return {...CHAT_STATE};
    throw new Error(`unexpected command ${command}`);
  });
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
    bridge: new DesktopBridge(BRIDGE_INFO, invoke, events),
    listeners,
    invoke,
  };
}

describe('desktopAgentChatClient', () => {
  it('delegates the session commands with the chat id and prompt', async () => {
    const {bridge, invoke} = sessionBridge();
    const client = desktopAgentChatClient(bridge);
    await expect(client.startChat?.('t-1')).resolves.toMatchObject({
      name: 'joseph-terminal-panel',
    });
    await expect(client.sendChat?.('t-1', 'hello')).resolves.toMatchObject({
      receipt: 'ran',
    });
    await expect(client.stopChat?.('t-1')).resolves.toBe(true);
    await expect(client.readChatState?.('t-1')).resolves.toMatchObject({
      phase: 'idle',
    });
    expect(invoke.mock.calls).toEqual([
      ['agent_session_start', {chatId: 't-1'}],
      ['agent_session_send', {chatId: 't-1', prompt: 'hello'}],
      ['agent_session_stop', {chatId: 't-1'}],
      ['agent_session_state', {chatId: 't-1'}],
    ]);
  });

  it('passes the shell’s errors through unchanged', async () => {
    const invoke = vi.fn<DesktopInvoke>(async () => {
      // eslint-disable-next-line @typescript-eslint/only-throw-error -- Tauri rejects with the command's error string.
      throw 'agent_session_send is not allowed';
    });
    const bridge = new DesktopBridge(BRIDGE_INFO, invoke);
    const client = desktopAgentChatClient(bridge);
    await expect(client.sendChat?.('t-1', 'hi')).rejects.toMatchObject({
      command: 'agent_session_send',
      message: 'agent_session_send is not allowed',
    });
  });

  it('filters the event channel down to the subscribed chat', async () => {
    const {bridge, listeners} = sessionBridge();
    const client = desktopAgentChatClient(bridge);
    const received: AgentChatMessage[] = [];
    const dispose = await client.subscribeChat?.('mine', message =>
      received.push(message)
    );
    expect(dispose).toBeTypeOf('function');
    listeners.get(AGENT_EVENT_CHANNEL)?.({
      chat_id: 'mine',
      event: {TextDelta: 'hi'},
    });
    listeners.get(AGENT_EVENT_CHANNEL)?.({
      chat_id: 'other',
      event: {TextDelta: 'nope'},
    });
    expect(received).toEqual([{kind: 'event', event: {TextDelta: 'hi'}}]);
    dispose?.();
    expect(listeners.size).toBe(0);
  });
});

describe('buildClients agent chat wiring', () => {
  it('wires the client only when a desktop bridge exists', async () => {
    // A browser has no bridge: the conversation keeps its fallbacks.
    expect(buildClients(DEMO_CONFIG).clients.agentChat).toBeUndefined();

    // An injected bridge wires the session in both modes.
    const {bridge} = sessionBridge();
    const demo = buildClients(DEMO_CONFIG, undefined, bridge);
    await expect(
      demo.clients.agentChat?.readChatState?.('t-1')
    ).resolves.toMatchObject({name: 'joseph-terminal-panel'});

    const live = buildClients(
      {...DEMO_CONFIG, marketApiUrl: 'http://market.test', demo: false},
      undefined,
      bridge
    );
    await expect(live.clients.agentChat?.stopChat?.('t-1')).resolves.toBe(true);
  });
});
