/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Component tests for the agent panel: the DEMO
 * refusal, the desktop-required state, the wired status client (ready,
 * Hermes profile, bridge-off, stale, failure), the status board rows
 * over the DEMO clients, the account follow-through, the attention dot
 * and the refresh button — plus the Tier-2 conversation: the DEMO and
 * desktop-required refusals, the wired send flow (start, send, streamed
 * deltas, ran and queued receipts, drained turns, failed drains, tool
 * pairs, stop), the session state line and the feature-level session
 * with its rail attention badge.
 */

import type {
  AgentBackend,
  AgentChatClient,
  AgentChatEvent,
  AgentChatMessage,
  AgentChatState,
  AgentHermesProfile,
  AgentSendReceipt,
  AgentStatus,
  AgentStatusClient,
  AgentTurnOutcome,
} from '@joseph/contracts';
import type {SlotBadge} from '@joseph/feature-registry';
import {DemoMarketDataClient} from '@joseph/mock-provider';
import {screen, waitFor} from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import {afterEach, describe, expect, it, vi} from 'vitest';
import {
  createFakeContext,
  renderFeature,
  type FakeContextOptions,
  type RenderedFeature,
} from '../trading/testing/fake-context';
import {AGENT_CHAT_ID} from './agent-chat';
import {createAgentChatSession} from './agent-chat-session';
import {AGENT_FEATURE} from './index';

let rendered: RenderedFeature | null = null;

afterEach(() => {
  rendered?.dispose();
  rendered = null;
});

/**
 * Builds a ready agent status.
 * @param backend The backend selection.
 * @param profile The Hermes profile selection.
 * @param checkedAtMs When the status was read.
 * @return Status.
 */
function ready(
  backend: AgentBackend,
  profile: AgentHermesProfile | null = null,
  checkedAtMs = Date.now()
): AgentStatus {
  return {state: 'ready', backend, profile, checked_at_ms: checkedAtMs};
}

/**
 * Builds a wired status client that answers with one status.
 * @param status The status the read answers with.
 * @return Client.
 */
function client(status: AgentStatus): AgentStatusClient {
  return {readAgentStatus: async () => status};
}

/**
 * Renders the agent panel over a fake context.
 * @param options Context overrides.
 * @return Render result with context and disposer.
 */
async function renderAgent(
  options: FakeContextOptions = {}
): Promise<RenderedFeature> {
  const result = await renderFeature(
    AGENT_FEATURE,
    'side-panel',
    undefined,
    createFakeContext(options)
  );
  rendered = result;
  return result;
}

describe('agent status panel', () => {
  it('refuses honestly in DEMO mode', async () => {
    await renderAgent();
    const status = await screen.findByTestId('agent-status');
    expect(status).toHaveTextContent('Unavailable');
    expect(status).toHaveTextContent(
      /connect the desktop app with the agent bridge enabled/
    );
    expect(status).toHaveTextContent(/does not fabricate status/);
    expect(screen.getByTestId('agent-attention')).toBeInTheDocument();
  });

  it('shows the desktop-required state outside the desktop app', async () => {
    await renderAgent({clients: {demo: false}});
    const status = await screen.findByTestId('agent-status');
    expect(status).toHaveTextContent(
      /only available in the Joseph desktop app/
    );
  });

  it('reads the status through a wired client', async () => {
    await renderAgent({clients: {agentStatus: client(ready('claude'))}});
    const status = await screen.findByTestId('agent-status');
    expect(status).toHaveTextContent('The agent bridge runs Claude Code.');
    expect(status).toHaveTextContent('Ready');
    expect(screen.queryByTestId('agent-attention')).not.toBeInTheDocument();
  });

  it('shows the Hermes profile of a wired status', async () => {
    await renderAgent({
      clients: {agentStatus: client(ready('hermes', {profile: 'work'}))},
    });
    expect(await screen.findByTestId('agent-status')).toHaveTextContent(
      'The agent bridge runs Hermes with the work profile.'
    );
  });

  it('shows the bridge-off state', async () => {
    await renderAgent({
      clients: {
        agentStatus: {
          readAgentStatus: async () => ({
            state: 'unavailable',
            reason: 'bridge-off',
            detail: null,
            checked_at_ms: Date.now(),
          }),
        },
      },
    });
    expect(await screen.findByTestId('agent-status')).toHaveTextContent(
      /turned off in the Joseph desktop app/
    );
  });

  it('marks an old status stale', async () => {
    await renderAgent({
      clients: {
        agentStatus: client(ready('claude', null, Date.now() - 200_000)),
      },
    });
    expect(await screen.findByTestId('agent-status')).toHaveTextContent(
      'Stale'
    );
  });

  it('reports a wired client failure', async () => {
    await renderAgent({
      clients: {
        agentStatus: {
          readAgentStatus: async () => {
            throw new Error('bridge down');
          },
        },
      },
    });
    const error = await screen.findByTestId('agent-error');
    expect(error).toHaveTextContent(
      'Couldn’t read the agent status: bridge down'
    );
    expect(screen.queryByTestId('agent-status')).not.toBeInTheDocument();
    expect(screen.getByTestId('agent-attention')).toBeInTheDocument();
  });

  it('answers the board rows over the existing clients', async () => {
    await renderAgent({clients: {market: new DemoMarketDataClient()}});
    expect(await screen.findByTestId('agent-row-feeds')).toHaveTextContent(
      'The market feed is healthy.'
    );
    expect(screen.getByTestId('agent-row-positions')).toHaveTextContent(
      'No positions are open.'
    );
    expect(screen.getByTestId('agent-row-alerts')).toHaveTextContent(
      'No alert jobs are armed.'
    );
    expect(screen.getByTestId('agent-row-screen')).toHaveTextContent(
      'The active chart shows BTCUSD on the 5m timeframe.'
    );
  });

  it('degrades one board row without losing the others', async () => {
    await renderAgent();
    // The fake market client refuses the venue list.
    expect(await screen.findByTestId('agent-row-feeds')).toHaveTextContent(
      /Couldn’t read the feed status/
    );
    expect(screen.getByTestId('agent-row-positions')).toHaveTextContent(
      'No positions are open.'
    );
  });

  it('follows the selected account into the positions row', async () => {
    const result = await renderAgent();
    await screen.findByTestId('agent-row-positions');
    const listPositions = vi.spyOn(
      result.ctx.clients.execution,
      'listPositions'
    );
    result.ctx.select({accountId: 'acc-2'});
    await waitFor(
      () => void expect(listPositions).toHaveBeenCalledWith('acc-2')
    );
  });

  it('refetches on demand', async () => {
    const readAgentStatus = vi.fn(async () => ready('codex'));
    await renderAgent({clients: {agentStatus: {readAgentStatus}}});
    await screen.findByText('The agent bridge runs Codex.');
    expect(readAgentStatus).toHaveBeenCalledTimes(1);
    await userEvent.setup().click(screen.getByTestId('agent-refresh'));
    await waitFor(() => void expect(readAgentStatus).toHaveBeenCalledTimes(2));
  });

  it('contributes the agent tab after news at order 16', async () => {
    const result = await renderAgent();
    const contributions = result.ctx.contributions('side-panel');
    expect(contributions).toHaveLength(1);
    expect(contributions[0]).toMatchObject({
      id: 'agent',
      title: 'Agent',
      order: 16,
      icon: 'activity',
    });
  });
});

/** Chat state the conversation fixture answers with. */
const CHAT_STATE: AgentChatState = {
  name: 'joseph-terminal-panel',
  phase: 'idle',
  queued: 0,
  cli_session_id: null,
  turns: 0,
  workdir: '/home/me/.joseph/agent-sessions/terminal-panel',
};

/** The empty turn outcome the conversation fixture answers with. */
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

/** Options of the conversation fixture. */
interface ChatFixtureOptions {
  /** The state the session reads answer with. */
  state?: AgentChatState;
  /**
   * What the state read answers with; defaults to `state`, and null
   * models a chat that never started.
   */
  stateRead?: AgentChatState | null;
  /** What the stop call answers with. */
  stopped?: boolean;
  /** When set, the send call rejects with this message. */
  sendError?: string;
}

/**
 * Builds the conversation client fixture: recorded calls, a
 * controllable send answer and the captured subscribers.
 * @param options State, stop and send answers.
 * @return Fixture.
 */
function chatFixture(options: ChatFixtureOptions = {}) {
  const state = options.state ?? CHAT_STATE;
  const stateRead = options.stateRead === undefined ? state : options.stateRead;
  const subscribers: Array<(message: AgentChatMessage) => void> = [];
  let resolveSend: ((receipt: AgentSendReceipt) => void) | null = null;
  const client: AgentChatClient = {
    startChat: vi.fn(async () => state),
    sendChat: vi.fn(() =>
      options.sendError === undefined
        ? new Promise<AgentSendReceipt>(resolve => {
            resolveSend = resolve;
          })
        : Promise.reject(new Error(options.sendError))
    ),
    stopChat: vi.fn(async () => options.stopped ?? true),
    readChatState: vi.fn(async () => stateRead),
    subscribeChat: vi.fn(
      async (_chatId: string, handler: (message: AgentChatMessage) => void) => {
        subscribers.push(handler);
        return () => undefined;
      }
    ),
  };
  return {
    client,
    subscribers,
    /**
     * Resolves the pending send call with a receipt.
     * @param receipt The receipt to resolve with.
     */
    send: (receipt: AgentSendReceipt) => {
      resolveSend?.(receipt);
    },
  };
}

/**
 * Sends one prompt through the rendered conversation.
 * @param text The prompt text.
 */
async function sendPrompt(text: string): Promise<void> {
  const user = userEvent.setup();
  await user.type(await screen.findByTestId('agent-chat-input'), text);
  await user.click(screen.getByTestId('agent-chat-send'));
}

describe('agent conversation panel', () => {
  it('refuses the conversation honestly in DEMO mode', async () => {
    await renderAgent();
    const unavailable = await screen.findByTestId('agent-chat-unavailable');
    expect(unavailable).toHaveTextContent(/never fabricates conversation/);
    expect(screen.queryByTestId('agent-chat-form')).not.toBeInTheDocument();
  });

  it('shows the desktop-required conversation state outside the desktop app', async () => {
    await renderAgent({clients: {demo: false}});
    expect(
      await screen.findByTestId('agent-chat-unavailable')
    ).toHaveTextContent(/only available in the Joseph desktop app/);
  });

  it('starts the session and sends the prompt through the wired client', async () => {
    // The chat never started: the send starts it first.
    const fixture = chatFixture({stateRead: null});
    await renderAgent({clients: {agentChat: fixture.client}});
    await sendPrompt('hello agent');
    expect(screen.getByTestId('agent-msg-user')).toHaveTextContent(
      'hello agent'
    );
    await waitFor(
      () =>
        void expect(fixture.client.startChat).toHaveBeenCalledWith(
          AGENT_CHAT_ID
        )
    );
    await waitFor(
      () =>
        void expect(fixture.client.sendChat).toHaveBeenCalledWith(
          AGENT_CHAT_ID,
          'hello agent'
        )
    );
    expect(screen.getByTestId('agent-waiting')).toBeInTheDocument();
    fixture.send({receipt: 'ran', outcome: {...OUTCOME}});
    await waitFor(
      () =>
        void expect(screen.getByTestId('agent-msg-agent')).toHaveAttribute(
          'data-status',
          'done'
        )
    );
  });

  it('streams deltas into the answer byte for byte', async () => {
    const fixture = chatFixture();
    await renderAgent({clients: {agentChat: fixture.client}});
    await sendPrompt('hi');
    const emit = (event: AgentChatEvent) =>
      fixture.subscribers[0]?.({kind: 'event', event});
    emit({TextDelta: 'Hel'});
    emit({TextDelta: 'lo\nwo'});
    emit({TextDelta: 'rld'});
    await waitFor(
      () =>
        void expect(screen.getByTestId('agent-msg-text').textContent).toBe(
          'Hello\nworld'
        )
    );
    fixture.send({receipt: 'ran', outcome: {...OUTCOME}});
    await waitFor(
      () =>
        void expect(screen.getByTestId('agent-msg-agent')).toHaveAttribute(
          'data-status',
          'done'
        )
    );
    // The streamed answer survives the receipt without duplication.
    expect(screen.getByTestId('agent-msg-text').textContent).toBe(
      'Hello\nworld'
    );
  });

  it('shows the queued position and the drained outcome', async () => {
    const fixture = chatFixture();
    await renderAgent({clients: {agentChat: fixture.client}});
    await sendPrompt('second prompt');
    fixture.send({receipt: 'queued', position: 2});
    await waitFor(
      () =>
        void expect(screen.getByTestId('agent-msg-agent')).toHaveTextContent(
          'The prompt is queued at position 2.'
        )
    );
    expect(screen.getByTestId('agent-msg-agent')).toHaveAttribute(
      'data-status',
      'queued'
    );
    // A drained turn does not stream deltas: its outcome arrives whole.
    fixture.subscribers[0]?.({
      kind: 'turn-finished',
      outcome: {...OUTCOME, events: [{TextDelta: 'drained answer'}]},
    });
    await waitFor(
      () =>
        void expect(screen.getByTestId('agent-msg-text').textContent).toBe(
          'drained answer'
        )
    );
    expect(screen.getByTestId('agent-msg-agent')).toHaveAttribute(
      'data-status',
      'done'
    );
  });

  it('reports a failed drain and keeps the queue place', async () => {
    const fixture = chatFixture();
    await renderAgent({clients: {agentChat: fixture.client}});
    await sendPrompt('risky prompt');
    fixture.send({receipt: 'queued', position: 1});
    // The queued receipt lands first; only then does the drain fail.
    await waitFor(
      () =>
        void expect(screen.getByTestId('agent-msg-agent')).toHaveAttribute(
          'data-status',
          'queued'
        )
    );
    fixture.subscribers[0]?.({kind: 'turn-failed', error: 'cli went away'});
    await waitFor(
      () =>
        void expect(screen.getByTestId('agent-msg-agent')).toHaveTextContent(
          /queued turn could not run: cli went away/
        )
    );
    expect(screen.getByTestId('agent-msg-agent')).toHaveTextContent(
      /keeps its queue place/
    );
    expect(screen.getByTestId('agent-msg-agent')).toHaveAttribute(
      'data-status',
      'failed'
    );
  });

  it('reports a failed send honestly', async () => {
    const fixture = chatFixture({
      sendError: 'agent_session_send is not allowed',
    });
    await renderAgent({clients: {agentChat: fixture.client}});
    await sendPrompt('hello');
    await waitFor(
      () =>
        void expect(screen.getByTestId('agent-msg-agent')).toHaveTextContent(
          'Couldn’t send the prompt: agent_session_send is not allowed'
        )
    );
    expect(screen.getByTestId('agent-msg-agent')).toHaveAttribute(
      'data-status',
      'failed'
    );
  });

  it('renders tool pairs and honest outcome notes', async () => {
    const fixture = chatFixture();
    await renderAgent({clients: {agentChat: fixture.client}});
    await sendPrompt('run something');
    const emit = (event: AgentChatEvent) =>
      fixture.subscribers[0]?.({kind: 'event', event});
    emit({ToolUse: {name: 'shell', call_id: 'c1', input: {command: 'ls'}}});
    emit({
      ToolResult: {
        name: 'shell',
        call_id: 'c1',
        output: 'file1\nfile2',
        duration_ms: 12,
        is_error: true,
      },
    });
    await waitFor(
      () =>
        void expect(screen.getByTestId('agent-msg-tool')).toHaveTextContent(
          'Used shell.'
        )
    );
    expect(screen.getByTestId('agent-tool-output').textContent).toBe(
      'file1\nfile2'
    );
    expect(screen.getByTestId('agent-msg-tool')).toHaveTextContent(
      'The tool call failed.'
    );
    fixture.send({
      receipt: 'ran',
      outcome: {...OUTCOME, exit_code: 1, stderr: 'diagnostics line'},
    });
    await waitFor(
      () =>
        void expect(screen.getByTestId('agent-msg-agent')).toHaveTextContent(
          'The CLI exited with code 1.'
        )
    );
    expect(screen.getByTestId('agent-turn-stderr')).toBeInTheDocument();
  });

  it('stops a running turn and reports when nothing was running', async () => {
    const fixture = chatFixture({
      state: {...CHAT_STATE, phase: 'running'},
      stopped: false,
    });
    const result = await renderAgent({clients: {agentChat: fixture.client}});
    const stop = await screen.findByTestId('agent-chat-stop');
    await waitFor(() => void expect(stop).toBeEnabled());
    await userEvent.setup().click(stop);
    await waitFor(
      () =>
        void expect(fixture.client.stopChat).toHaveBeenCalledWith(AGENT_CHAT_ID)
    );
    await waitFor(
      () =>
        void expect(result.ctx.notifications).toContainEqual({
          message: 'No turn was running to stop.',
          tone: 'info',
        })
    );
  });

  it('shows the session state line', async () => {
    const fixture = chatFixture({
      state: {...CHAT_STATE, turns: 2, cli_session_id: 'ses-1'},
    });
    await renderAgent({clients: {agentChat: fixture.client}});
    await waitFor(
      () =>
        void expect(
          screen.getByTestId('agent-session-state')
        ).toHaveTextContent(
          'The session is idle. 2 turns have run. Turns run in /home/me/.joseph/agent-sessions/terminal-panel. The CLI session is ses-1.'
        )
    );
  });
});

describe('agent conversation session', () => {
  it('dots the rail when a turn finishes unread and clears it when the panel opens', () => {
    const fixture = chatFixture();
    const badges: Array<SlotBadge | null> = [];
    const session = createAgentChatSession({
      agentChat: fixture.client,
      setBadge: badge => badges.push(badge),
    });
    expect(fixture.subscribers.length).toBe(1);
    // A turn finishes while the panel is closed: the badge lights up.
    fixture.subscribers[0]?.({kind: 'turn-finished', outcome: {...OUTCOME}});
    expect(badges.at(-1)).toEqual({
      label: '1 unread agent turn',
      tone: 'attention',
    });
    // A failed turn dots the rail too.
    fixture.subscribers[0]?.({kind: 'turn-failed', error: 'cli went away'});
    expect(badges.at(-1)).toEqual({
      label: '2 unread agent turns',
      tone: 'attention',
    });
    // Opening the panel reads the unread turns away.
    session.markViewActive(true);
    expect(badges.at(-1)).toBeNull();
    session.dispose();
  });

  it('keeps streaming events out of the rail badge churn', () => {
    const fixture = chatFixture();
    let badgeCalls = 0;
    const session = createAgentChatSession({
      agentChat: fixture.client,
      setBadge: () => {
        badgeCalls += 1;
      },
    });
    fixture.subscribers[0]?.({kind: 'event', event: {TextDelta: 'hi'}});
    fixture.subscribers[0]?.({kind: 'event', event: {TextDelta: ' there'}});
    expect(badgeCalls).toBe(0);
    session.dispose();
  });

  it('drops deliveries after dispose without throwing', () => {
    const fixture = chatFixture();
    const session = createAgentChatSession({agentChat: fixture.client});
    const handler = fixture.subscribers[0];
    session.dispose();
    expect(() =>
      handler?.({kind: 'turn-finished', outcome: {...OUTCOME}})
    ).not.toThrow();
  });
});
