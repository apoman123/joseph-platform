/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Model tests for the agent status panel: the status
 * resolution (wired client, DEMO refusal, desktop-required and
 * bridge-disabled states), the display-state machine, and the status
 * board's answer sentences — plus the conversation model: the chat
 * id rule, the availability resolution, the thread reducer (streamed
 * deltas, tool pairs, receipts, drains and orphan deliveries), the
 * honest notes, the session state sentence and the unread badge.
 */

import {
  type AgentBackend,
  type AgentChatClient,
  type AgentChatState,
  type AgentHermesProfile,
  type AgentStatus,
  type AgentStatusClient,
  type AgentTurnOutcome,
  type AgentTurnResult,
  type AgentUnavailableReason,
  type AlertJob,
  type FeedHealth,
  type Position,
} from '@joseph/contracts';
import {describe, expect, it} from 'vitest';
import {desktopAgentStatusClient} from '../../composition/clients';
import {
  DesktopBridge,
  type DesktopInfo,
} from '../../composition/desktop-bridge';
import {
  AGENT_CHAT_ID,
  chatThreadReducer,
  chatUnavailableSentence,
  EMPTY_THREAD,
  resolveAgentChatAvailability,
  sessionStateSentence,
  turnNotes,
  unreadBadgeLabel,
  type AgentThreadEntry,
  type ChatThreadState,
} from './agent-chat';
import {
  alertSentence,
  backendLabel,
  boardRow,
  feedSentence,
  positionSentence,
  readySentence,
  resolveAgentStatus,
  selectionSentence,
  statusBadge,
  statusLabel,
  statusSentence,
  statusView,
  STALE_AFTER_MS,
  unavailableSentence,
} from './agent-model';

/** A desktop bridge stand-in for the resolver tests. */
const bridge = {} as unknown as DesktopBridge;

/** Desktop facts for the wired-client tests. */
const DESKTOP_INFO: DesktopInfo = {
  platform: 'linux',
  version: '0.5.0',
  primary_modifier: 'Ctrl',
  keeps_browser_reserved_keys: true,
};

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
  checkedAtMs = 1_000
): Extract<AgentStatus, {state: 'ready'}> {
  return {state: 'ready', backend, profile, checked_at_ms: checkedAtMs};
}

/**
 * Builds an unavailable agent status.
 * @param reason Why the status is unavailable.
 * @param detail The source's explanation, when it gave one.
 * @param checkedAtMs When the read was attempted.
 * @return Status.
 */
function unavailable(
  reason: AgentUnavailableReason,
  detail: string | null = null,
  checkedAtMs = 1_000
): Extract<AgentStatus, {state: 'unavailable'}> {
  return {state: 'unavailable', reason, detail, checked_at_ms: checkedAtMs};
}

/**
 * Builds a feed health record for the mock venue.
 * @param state The venue's health state.
 * @return Health record.
 */
function health(state: FeedHealth['state']): FeedHealth {
  return {
    venue: 'mock',
    state,
    feed_mode: 'AUTO',
    feed_state: 'DEMO',
    transport: 'MOCK',
    reconnects: 0,
    gaps_detected: 0,
    as_of_ms: 1_000,
  };
}

/**
 * Builds an open position.
 * @param accountId The account the position belongs to.
 * @param side Long or short.
 * @param unrealized The unrealized PnL, when the engine sent one.
 * @return Position.
 */
function position(
  accountId: string,
  side: 'long' | 'short',
  unrealized: string | null
): Position {
  return {
    position_id: `pos-${accountId}-${side}`,
    account_id: accountId,
    instrument_id: 'mock:perp:BTCUSD',
    side,
    quantity_base: '1',
    unrealized_pnl: unrealized,
    realized_pnl: '0',
    mode: 'PAPER',
    stale: false,
    as_of_ms: 1_000,
  };
}

/**
 * Builds an alert job.
 * @param state The job's lifecycle state.
 * @return Job.
 */
function job(state?: AlertJob['state']): AlertJob {
  return {
    created_at_ms: 1_000,
    instrument_id: 'mock:perp:BTCUSD',
    job_id: 'job',
    last_processed_ms: 1_000,
    tf: '5m',
    state,
  };
}

describe('agent status resolution', () => {
  it('lets a wired status client win', async () => {
    const client: AgentStatusClient = {
      readAgentStatus: async () => ready('codex'),
    };
    const status = await resolveAgentStatus({
      client,
      demo: true,
      desktop: null,
      now: () => 5_000,
    });
    expect(status).toEqual(ready('codex'));
  });

  it('propagates a wired client rejection', async () => {
    const client: AgentStatusClient = {
      readAgentStatus: async () => {
        throw new Error('bridge down');
      },
    };
    await expect(
      resolveAgentStatus({
        client,
        demo: false,
        desktop: null,
        now: () => 5_000,
      })
    ).rejects.toThrow('bridge down');
  });

  it('resolves a live desktop bridge through the wired client', async () => {
    const desktop = new DesktopBridge(DESKTOP_INFO, async command => {
      if (command !== 'agent_status') {
        throw new Error(`unexpected command ${command}`);
      }
      return {
        enabled: true,
        kind: 'hermes',
        hermes_profile: 'work',
        binary: null,
        timeout_secs: 300,
      };
    });
    const status = await resolveAgentStatus({
      client: desktopAgentStatusClient(desktop),
      demo: false,
      desktop,
      now: () => 5_000,
    });
    expect(status).toMatchObject({
      state: 'ready',
      backend: 'hermes',
      profile: {profile: 'work'},
    });
  });

  it('resolves a turned-off bridge over the DEMO refusal', async () => {
    const desktop = new DesktopBridge(DESKTOP_INFO, async () => ({
      enabled: false,
      kind: 'claude',
      hermes_profile: null,
      binary: null,
      timeout_secs: 300,
    }));
    const status = await resolveAgentStatus({
      client: desktopAgentStatusClient(desktop),
      demo: true,
      desktop,
      now: () => 6_000,
    });
    expect(status).toMatchObject({
      state: 'unavailable',
      reason: 'bridge-off',
    });
  });

  it('refuses honestly in DEMO mode', async () => {
    const status = await resolveAgentStatus({
      demo: true,
      desktop: null,
      now: () => 5_000,
    });
    if (status.state !== 'unavailable') {
      throw new Error('expected an unavailable status');
    }
    expect(status.reason).toBe('desktop-required');
    expect(status.detail).toMatch(
      /connect the desktop app with the agent bridge enabled/
    );
    expect(status.detail).toMatch(/DEMO mode does not fabricate status/);
    expect(status.checked_at_ms).toBe(5_000);
  });

  it('reports the desktop-required state without a bridge', async () => {
    const status = await resolveAgentStatus({
      demo: false,
      desktop: null,
      now: () => 7_000,
    });
    expect(status).toEqual(unavailable('desktop-required', null, 7_000));
  });

  it('reports the bridge-disabled state with the desktop app connected', async () => {
    const status = await resolveAgentStatus({
      demo: false,
      desktop: bridge,
      now: () => 9_000,
    });
    expect(status).toEqual(unavailable('bridge-disabled', null, 9_000));
  });
});

describe('agent status display', () => {
  it('labels the three backends', () => {
    expect(backendLabel('claude')).toBe('Claude Code');
    expect(backendLabel('codex')).toBe('Codex');
    expect(backendLabel('hermes')).toBe('Hermes');
  });

  it('sentences a ready status', () => {
    expect(readySentence(ready('claude'))).toBe(
      'The agent bridge runs Claude Code.'
    );
    expect(readySentence(ready('codex'))).toBe('The agent bridge runs Codex.');
    expect(readySentence(ready('hermes'))).toBe(
      'The agent bridge runs Hermes with its default profile.'
    );
    expect(readySentence(ready('hermes', {profile: 'work'}))).toBe(
      'The agent bridge runs Hermes with the work profile.'
    );
  });

  it('sentences each unavailable reason', () => {
    expect(unavailableSentence(unavailable('desktop-required'))).toBe(
      'The agent status is only available in the Joseph desktop app. Connect the desktop app with the agent bridge enabled to see it here.'
    );
    expect(unavailableSentence(unavailable('bridge-off'))).toBe(
      'The agent bridge is turned off in the Joseph desktop app. Turn it on in the desktop app’s agent settings to see the agent status here.'
    );
    expect(unavailableSentence(unavailable('bridge-disabled'))).toBe(
      'The desktop app is connected, but the Terminal window cannot read the agent bridge status in this build.'
    );
  });

  it('prefers the source’s own detail', () => {
    expect(
      unavailableSentence(unavailable('desktop-required', 'Custom refusal.'))
    ).toBe('Custom refusal.');
  });

  it('maps the status, error and clock to the display state', () => {
    expect(statusView(null, null, 1_000)).toBe('loading');
    expect(statusView(null, 'boom', 1_000)).toBe('error');
    expect(statusView(ready('claude', null, 500), null, 1_000)).toBe('ready');
    expect(statusView(ready('claude', null, 0), null, STALE_AFTER_MS)).toBe(
      'ready'
    );
    expect(statusView(ready('claude', null, 0), null, STALE_AFTER_MS + 1)).toBe(
      'stale'
    );
    expect(statusView(unavailable('bridge-off'), 'boom', 1_000)).toBe(
      'unavailable'
    );
  });

  it('labels and badges the display states', () => {
    expect(statusLabel('loading')).toBe('Loading');
    expect(statusLabel('ready')).toBe('Ready');
    expect(statusLabel('stale')).toBe('Stale');
    expect(statusLabel('unavailable')).toBe('Unavailable');
    expect(statusLabel('error')).toBe('Error');
    expect(statusBadge('ready')).toBe('j-badge--bid');
    expect(statusBadge('error')).toBe('j-badge--ask');
    expect(statusBadge('stale')).toBe('j-badge--muted');
    expect(statusBadge('unavailable')).toBe('j-badge--muted');
  });

  it('sentences the resolved status', () => {
    expect(statusSentence(ready('codex'))).toBe('The agent bridge runs Codex.');
    expect(statusSentence(unavailable('bridge-off'))).toBe(
      'The agent bridge is turned off in the Joseph desktop app. Turn it on in the desktop app’s agent settings to see the agent status here.'
    );
  });
});

describe('status board', () => {
  it('answers the feeds row', () => {
    expect(feedSentence([])).toBe('No market feeds are configured.');
    expect(feedSentence([health('HEALTHY')])).toBe(
      'The market feed is healthy.'
    );
    expect(feedSentence([health('DEGRADED')])).toBe(
      'The market feed is degraded.'
    );
    expect(feedSentence([health('HEALTHY'), health('HEALTHY')])).toBe(
      'All 2 market feeds are healthy.'
    );
    expect(feedSentence([health('HEALTHY'), health('STALE')])).toBe(
      'The market feeds are not all healthy: 1 healthy, 0 degraded, 1 stale and 0 unavailable.'
    );
  });

  it('answers the positions row', () => {
    expect(positionSentence([])).toBe('No positions are open.');
    expect(positionSentence([position('acc-1', 'long', '12.5')])).toBe(
      'There is 1 open position with +12.50 unrealized PnL.'
    );
    expect(
      positionSentence([
        position('acc-1', 'long', '10'),
        position('acc-1', 'short', '2.5'),
      ])
    ).toBe('There are 2 open positions with +12.50 unrealized PnL.');
    expect(positionSentence([position('acc-1', 'long', '-3.25')])).toBe(
      'There is 1 open position with −3.25 unrealized PnL.'
    );
    expect(positionSentence([position('acc-1', 'long', null)])).toBe(
      'There is 1 open position.'
    );
    expect(
      positionSentence([
        position('acc-1', 'long', '1'),
        position('acc-2', 'short', '2'),
      ])
    ).toBe('There are 2 open positions across 2 accounts.');
  });

  it('answers the alert jobs row', () => {
    expect(alertSentence([])).toBe('No alert jobs are armed.');
    expect(alertSentence([job(), job('triggered')])).toBe(
      'There are 2 alert jobs: 1 active, 1 triggered and 0 expired.'
    );
    expect(alertSentence([job('expired')])).toBe(
      'There is 1 alert job: 0 active, 0 triggered and 1 expired.'
    );
  });

  it('answers the on-screen row', () => {
    expect(selectionSentence('mock:perp:BTCUSD', '5m')).toBe(
      'The active chart shows BTCUSD on the 5m timeframe.'
    );
    expect(selectionSentence('malformed', '1d')).toBe(
      'The active chart shows malformed on the 1d timeframe.'
    );
  });

  it('maps settled reads to rows', async () => {
    const [ok, bad] = await Promise.allSettled([
      Promise.resolve('42'),
      Promise.reject(new Error('down')),
    ]);
    expect(boardRow(ok, 'the answer', value => `Answer: ${value}.`)).toEqual({
      answer: 'Answer: 42.',
      error: null,
    });
    expect(boardRow(bad, 'feed status', () => 'unused')).toEqual({
      answer: null,
      error: 'Couldn’t read the feed status: down',
    });
  });
});

/**
 * Builds a chat state snapshot for the conversation tests.
 * @param patch Field overrides.
 * @return The state.
 */
function chatState(patch: Partial<AgentChatState> = {}): AgentChatState {
  return {
    name: 'joseph-terminal-panel',
    phase: 'idle',
    queued: 0,
    cli_session_id: null,
    turns: 0,
    workdir: '/home/me/.joseph/agent-sessions/terminal-panel',
    ...patch,
  };
}

/**
 * Builds a terminal result record for the conversation tests.
 * @param patch Field overrides.
 * @return The record.
 */
function turnResult(patch: Partial<AgentTurnResult> = {}): AgentTurnResult {
  return {
    session_id: null,
    exit_code: null,
    text: null,
    tokens: null,
    duration_ms: null,
    error: null,
    num_turns: null,
    replay_gap: false,
    ...patch,
  };
}

/**
 * Builds a turn outcome for the conversation tests.
 * @param patch Field overrides.
 * @return The outcome.
 */
function outcome(patch: Partial<AgentTurnOutcome> = {}): AgentTurnOutcome {
  return {
    events: [],
    result: null,
    exit_code: 0,
    stderr: '',
    truncated: false,
    ignored_events: 0,
    stopped: false,
    pre_session_failure: null,
    ...patch,
  };
}

/**
 * Builds a wired chat client with every method, for the availability
 * tests.
 * @return The client.
 */
function wiredChatClient(): AgentChatClient {
  return {
    startChat: async () => chatState(),
    sendChat: async () => ({receipt: 'queued', position: 1}),
    stopChat: async () => true,
    readChatState: async () => chatState(),
    subscribeChat: async () => () => undefined,
  };
}

/**
 * Returns the thread's agent entries.
 * @param thread The current thread.
 * @return The agent entries, oldest first.
 */
function agentEntries(thread: ChatThreadState): AgentThreadEntry[] {
  return thread.entries.filter(
    (entry): entry is AgentThreadEntry => entry.kind === 'agent'
  );
}

/**
 * Returns the thread's first agent entry, failing when it is absent.
 * @param thread The current thread.
 * @return The entry.
 * @throws `Error` when the thread has no agent entry.
 */
function firstAgent(thread: ChatThreadState): AgentThreadEntry {
  const [entry] = agentEntries(thread);
  if (entry === undefined) throw new Error('expected an agent entry');
  return entry;
}

/**
 * Starts a thread with one sent prompt (user id 1, response id 2).
 * @return The thread.
 */
function withPrompt(): ChatThreadState {
  return chatThreadReducer(EMPTY_THREAD, {
    type: 'prompt',
    text: 'hello',
    userId: 1,
    responseId: 2,
  });
}

describe('agent conversation model', () => {
  it('names the chat id by the desktop session rule', () => {
    expect(AGENT_CHAT_ID).toMatch(/^[A-Za-z0-9_-]{1,48}$/);
  });

  it('resolves a wired client, the DEMO refusal and the desktop states', async () => {
    expect(
      await resolveAgentChatAvailability({
        client: wiredChatClient(),
        demo: true,
        desktop: null,
      })
    ).toEqual({state: 'ready'});
    const refused = await resolveAgentChatAvailability({
      demo: true,
      desktop: null,
    });
    if (refused.state !== 'unavailable') {
      throw new Error('expected an unavailable availability');
    }
    expect(refused.reason).toBe('desktop-required');
    expect(refused.detail).toMatch(/never fabricates conversation/);
    expect(
      await resolveAgentChatAvailability({demo: false, desktop: null})
    ).toEqual({state: 'unavailable', reason: 'desktop-required', detail: null});
    expect(
      await resolveAgentChatAvailability({demo: false, desktop: bridge})
    ).toEqual({
      state: 'unavailable',
      reason: 'bridge-disabled',
      detail: null,
    });
  });

  it('treats a partial client as not wired', async () => {
    const partial: AgentChatClient = {startChat: async () => chatState()};
    expect(
      await resolveAgentChatAvailability({
        client: partial,
        demo: false,
        desktop: null,
      })
    ).toEqual({state: 'unavailable', reason: 'desktop-required', detail: null});
  });

  it('appends a prompt as a user entry and a sending response', () => {
    const thread = withPrompt();
    expect(thread.entries).toHaveLength(2);
    expect(thread.entries[0]).toMatchObject({kind: 'user', text: 'hello'});
    expect(thread.entries[1]).toMatchObject({
      kind: 'agent',
      status: 'sending',
      streamed: false,
    });
    expect(thread.nextId).toBe(3);
  });

  it('concatenates streamed deltas byte for byte', () => {
    let thread = withPrompt();
    thread = chatThreadReducer(thread, {
      type: 'event',
      event: {TextDelta: 'Hel'},
    });
    thread = chatThreadReducer(thread, {
      type: 'event',
      event: {TextDelta: 'lo\nwo'},
    });
    thread = chatThreadReducer(thread, {
      type: 'event',
      event: {TextDelta: 'rld'},
    });
    const agent = firstAgent(thread);
    expect(agent.segments).toEqual([{kind: 'text', text: 'Hello\nworld'}]);
    expect(agent.streamed).toBe(true);
  });

  it('pairs tool uses with results by call id', () => {
    let thread = withPrompt();
    thread = chatThreadReducer(thread, {
      type: 'event',
      event: {TextDelta: 'before'},
    });
    thread = chatThreadReducer(thread, {
      type: 'event',
      event: {
        ToolUse: {name: 'read_file', call_id: 'c1', input: {path: 'notes.txt'}},
      },
    });
    thread = chatThreadReducer(thread, {
      type: 'event',
      event: {
        ToolResult: {
          name: 'read_file',
          call_id: 'c1',
          output: 'file body',
          duration_ms: 12,
          is_error: false,
        },
      },
    });
    thread = chatThreadReducer(thread, {
      type: 'event',
      event: {TextDelta: ' after'},
    });
    expect(firstAgent(thread).segments).toEqual([
      {kind: 'text', text: 'before'},
      {
        kind: 'tool',
        name: 'read_file',
        callId: 'c1',
        input: {path: 'notes.txt'},
        result: {output: 'file body', durationMs: 12, isError: false},
      },
      {kind: 'text', text: ' after'},
    ]);
  });

  it('keeps an unpaired tool result as its own entry', () => {
    // A bare Codex error line carries no call id and pairs with nothing.
    let thread = withPrompt();
    thread = chatThreadReducer(thread, {
      type: 'event',
      event: {
        ToolResult: {
          name: null,
          call_id: null,
          output: 'stream error',
          duration_ms: null,
          is_error: true,
        },
      },
    });
    expect(firstAgent(thread).segments).toEqual([
      {
        kind: 'tool',
        name: null,
        callId: null,
        input: null,
        result: {output: 'stream error', durationMs: null, isError: true},
      },
    ]);
  });

  it('drops events with no running response', () => {
    const thread = chatThreadReducer(EMPTY_THREAD, {
      type: 'event',
      event: {TextDelta: 'hi'},
    });
    expect(thread).toEqual(EMPTY_THREAD);
  });

  it('resolves a ran receipt without re-folding streamed events', () => {
    let thread = withPrompt();
    thread = chatThreadReducer(thread, {
      type: 'event',
      event: {TextDelta: 'Hi'},
    });
    thread = chatThreadReducer(thread, {
      type: 'ran',
      responseId: 2,
      outcome: outcome({
        events: [{TextDelta: 'Hi'}],
        result: turnResult({exit_code: 0}),
      }),
    });
    const agent = firstAgent(thread);
    expect(agent.segments).toEqual([{kind: 'text', text: 'Hi'}]);
    expect(agent.status).toBe('done');
    expect(agent.outcome).toMatchObject({exit_code: 0});
  });

  it('folds a ran receipt that arrives without the stream', () => {
    const thread = chatThreadReducer(withPrompt(), {
      type: 'ran',
      responseId: 2,
      outcome: outcome({events: [{TextDelta: 'Hi'}]}),
    });
    expect(firstAgent(thread).segments).toEqual([{kind: 'text', text: 'Hi'}]);
  });

  it('replaces the partial text with the whole reply after a replay gap', () => {
    let thread = withPrompt();
    thread = chatThreadReducer(thread, {
      type: 'event',
      event: {TextDelta: 'partial'},
    });
    thread = chatThreadReducer(thread, {
      type: 'ran',
      responseId: 2,
      outcome: outcome({
        result: turnResult({replay_gap: true, text: 'whole reply'}),
      }),
    });
    expect(firstAgent(thread).answerOverride).toBe('whole reply');
  });

  it('shows the queue position from a queued receipt', () => {
    const thread = chatThreadReducer(withPrompt(), {
      type: 'queued',
      responseId: 2,
      position: 2,
    });
    const agent = firstAgent(thread);
    expect(agent.status).toBe('queued');
    expect(thread.pending).toEqual([2]);
    expect(turnNotes(agent)).toContainEqual({
      text: 'The prompt is queued at position 2.',
      tone: 'info',
    });
  });

  it('drains a queued turn into the first pending response', () => {
    let thread = withPrompt();
    thread = chatThreadReducer(thread, {
      type: 'prompt',
      text: 'second',
      userId: 3,
      responseId: 4,
    });
    thread = chatThreadReducer(thread, {
      type: 'queued',
      responseId: 4,
      position: 1,
    });
    thread = chatThreadReducer(thread, {
      type: 'drained',
      outcome: outcome({events: [{TextDelta: 'drained answer'}]}),
    });
    const [first, second] = agentEntries(thread);
    if (first === undefined || second === undefined) {
      throw new Error('expected two agent entries');
    }
    // The first turn is still running; the drained one landed whole.
    expect(first.status).toBe('sending');
    expect(second.status).toBe('done');
    expect(second.segments).toEqual([{kind: 'text', text: 'drained answer'}]);
    expect(thread.pending).toEqual([]);
  });

  it('marks a failed drain and keeps the queue place', () => {
    let thread = chatThreadReducer(withPrompt(), {
      type: 'queued',
      responseId: 2,
      position: 1,
    });
    thread = chatThreadReducer(thread, {
      type: 'drain-failed',
      error: 'cli went away',
    });
    const agent = firstAgent(thread);
    expect(agent.status).toBe('failed');
    expect(agent.error).toBe(
      'The queued turn could not run: cli went away. The prompt keeps its queue place.'
    );
    // The runtime keeps the prompt queued, so a later drain reports to
    // this same response.
    const later = chatThreadReducer(thread, {
      type: 'drained',
      outcome: outcome({events: [{TextDelta: 'retry answer'}]}),
    });
    expect(firstAgent(later).segments).toEqual([
      {kind: 'text', text: 'retry answer'},
    ]);
  });

  it('lands an orphan drained outcome as its own honest entry', () => {
    const thread = chatThreadReducer(EMPTY_THREAD, {
      type: 'drained',
      outcome: outcome({events: [{TextDelta: 'late answer'}]}),
    });
    const agent = firstAgent(thread);
    expect(agent.status).toBe('done');
    expect(agent.notice).toBe(
      'A queued turn finished outside this panel’s thread.'
    );
    expect(agent.segments).toEqual([{kind: 'text', text: 'late answer'}]);
  });

  it('fails a send honestly', () => {
    const thread = chatThreadReducer(withPrompt(), {
      type: 'send-failed',
      responseId: 2,
      error: 'bridge down',
    });
    const agent = firstAgent(thread);
    expect(agent.status).toBe('failed');
    expect(agent.error).toBe('Couldn’t send the prompt: bridge down');
  });

  it('sentences the outcome’s honest facts', () => {
    const stopped = chatThreadReducer(withPrompt(), {
      type: 'ran',
      responseId: 2,
      outcome: outcome({stopped: true}),
    });
    expect(turnNotes(firstAgent(stopped))).toContainEqual({
      text: 'You stopped this turn.',
      tone: 'info',
    });
    const failed = chatThreadReducer(withPrompt(), {
      type: 'ran',
      responseId: 2,
      outcome: outcome({
        exit_code: 1,
        pre_session_failure: 'bad profile',
        result: turnResult({error: 'Gateway connection failed'}),
        truncated: true,
        ignored_events: 2,
      }),
    });
    const notes = turnNotes(firstAgent(failed));
    expect(notes).toContainEqual({
      text: 'The turn never started: bad profile',
      tone: 'error',
    });
    expect(notes).toContainEqual({
      text: 'The turn ended in error: Gateway connection failed',
      tone: 'error',
    });
    expect(notes).toContainEqual({
      text: 'The CLI exited with code 1.',
      tone: 'info',
    });
    expect(notes).toContainEqual({
      text: 'The output was cut at the size limit.',
      tone: 'info',
    });
    expect(notes).toContainEqual({
      text: '2 stream lines were not understood and skipped.',
      tone: 'info',
    });
  });

  it('counts skipped stream lines in the singular', () => {
    const thread = chatThreadReducer(withPrompt(), {
      type: 'ran',
      responseId: 2,
      outcome: outcome({ignored_events: 1}),
    });
    expect(turnNotes(firstAgent(thread))).toContainEqual({
      text: '1 stream line was not understood and skipped.',
      tone: 'info',
    });
  });

  it('sentences the session state', () => {
    expect(sessionStateSentence(null, null)).toBe(
      'The session has not started. Send a prompt to start it.'
    );
    expect(sessionStateSentence(chatState(), null)).toBe(
      'The session is idle. 0 turns have run. Turns run in /home/me/.joseph/agent-sessions/terminal-panel.'
    );
    expect(
      sessionStateSentence(
        chatState({
          phase: 'running',
          queued: 2,
          turns: 3,
          cli_session_id: 'ses-1',
        }),
        null
      )
    ).toBe(
      'A turn is running. 2 prompts are queued. 3 turns have run. Turns run in /home/me/.joseph/agent-sessions/terminal-panel. The CLI session is ses-1.'
    );
    expect(sessionStateSentence(chatState({turns: 1}), null)).toContain(
      '1 turn has run.'
    );
  });

  it('prefixes the backend phrase when the status is ready', () => {
    expect(sessionStateSentence(null, ready('claude'))).toBe(
      'The conversation runs Claude Code. The session has not started. Send a prompt to start it.'
    );
    expect(
      sessionStateSentence(null, ready('hermes', {profile: 'work'}))
    ).toContain('The conversation runs Hermes with the work profile.');
    expect(sessionStateSentence(null, unavailable('bridge-off'))).toBe(
      'The session has not started. Send a prompt to start it.'
    );
  });

  it('sentences each unavailable reason and prefers the detail', () => {
    expect(chatUnavailableSentence('desktop-required', null)).toBe(
      'The agent conversation is only available in the Joseph desktop app. Connect the desktop app with the agent bridge enabled to chat here.'
    );
    expect(chatUnavailableSentence('bridge-off', null)).toBe(
      'The agent bridge is turned off in the Joseph desktop app. Turn it on in the desktop app’s agent settings to chat here.'
    );
    expect(chatUnavailableSentence('bridge-disabled', null)).toBe(
      'The desktop app is connected, but the Terminal window cannot run agent conversations in this build.'
    );
    expect(chatUnavailableSentence('desktop-required', 'Custom refusal.')).toBe(
      'Custom refusal.'
    );
  });

  it('labels the unread badge', () => {
    expect(unreadBadgeLabel(1)).toBe('1 unread agent turn');
    expect(unreadBadgeLabel(2)).toBe('2 unread agent turns');
  });
});
