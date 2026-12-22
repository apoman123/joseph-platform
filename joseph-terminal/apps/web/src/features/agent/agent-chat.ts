/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The pure seam of the agent conversation: the chat id
 * the panel talks over, the availability resolution (a wired client
 * first, then the honest DEMO refusal, then the desktop-required and
 * bridge-disabled states), the thread reducer that folds the event
 * stream and the send receipts into messages (TextDelta chunks
 * concatenate to the answer byte for byte; tool uses and results pair
 * by call id), the honest error and state sentences, and the unread
 * badge label.
 */

import type {
  AgentChatClient,
  AgentChatEvent,
  AgentChatState,
  AgentStatus,
  AgentTurnOutcome,
  AgentUnavailableReason,
} from '@joseph/contracts';
import {translate} from '@joseph/i18n';
import {DemoAgentChatClient} from '@joseph/mock-provider';
import type {DesktopBridge} from '../../composition/desktop-bridge';
import {backendLabel, messageOf} from './agent-model';

/**
 * The chat id of the terminal's agent conversation. It follows the
 * desktop session-name rule (1 to 48 characters of `[A-Za-z0-9_-]`,
 * prefixed with `joseph-` by the shell), so the panel, its session
 * folder and its continuity all hang off this one stable id.
 */
export const AGENT_CHAT_ID = 'terminal-panel';

/** The conversation's availability: ready, or honestly unavailable. */
export type AgentChatAvailability =
  | {
      /** The wired chat client can host the conversation. */
      state: 'ready';
    }
  | {
      /** The conversation cannot run here; `reason` says why. */
      state: 'unavailable';
      /** Why the conversation is unavailable. */
      reason: AgentUnavailableReason;
      /** The source's own explanation (for example a DEMO refusal). */
      detail: string | null;
    };

/** What the availability resolution needs from its caller. */
export interface AgentChatInput {
  /** The wired chat client, when composition provided one. */
  client?: AgentChatClient;
  /** Whether these clients serve synthetic DEMO data. */
  demo: boolean;
  /** The page's desktop bridge; null in a browser. */
  desktop: DesktopBridge | null;
}

/** The honest sentences for each unavailable reason. */
const CHAT_UNAVAILABLE_SENTENCES: Record<AgentUnavailableReason, string> = {
  'desktop-required':
    'The agent conversation is only available in the Joseph desktop app. Connect the desktop app with the agent bridge enabled to chat here.',
  'bridge-off':
    'The agent bridge is turned off in the Joseph desktop app. Turn it on in the desktop app’s agent settings to chat here.',
  'bridge-disabled':
    'The desktop app is connected, but the Terminal window cannot run agent conversations in this build.',
};

/**
 * Resolves the conversation's availability, honestly. A wired chat
 * client with every method wins; DEMO refuses instead of fabricating a
 * conversation; a hosted web terminal reports the desktop-required
 * state; and with the desktop app connected but no chat client wired,
 * the panel reports the bridge-disabled state.
 * @param input The client, mode and bridge.
 * @return The availability.
 */
export async function resolveAgentChatAvailability(
  input: AgentChatInput
): Promise<AgentChatAvailability> {
  const client = input.client;
  const complete =
    client !== undefined &&
    client.startChat !== undefined &&
    client.sendChat !== undefined &&
    client.stopChat !== undefined &&
    client.readChatState !== undefined &&
    client.subscribeChat !== undefined;
  if (complete) return {state: 'ready'};
  if (input.demo) {
    // DEMO refuses the conversation instead of fabricating one; the
    // refusal sentence is the honest guidance.
    const refusal: AgentChatClient = new DemoAgentChatClient();
    try {
      await refusal.readChatState?.(AGENT_CHAT_ID);
    } catch (error: unknown) {
      return {
        state: 'unavailable',
        reason: 'desktop-required',
        detail: messageOf(error),
      };
    }
  }
  if (input.desktop === null) {
    return {state: 'unavailable', reason: 'desktop-required', detail: null};
  }
  return {state: 'unavailable', reason: 'bridge-disabled', detail: null};
}

/**
 * The lifecycle state of one agent response in the thread: the send
 * call is in flight (`sending`), the prompt waits in the chat's queue
 * (`queued`), the turn completed (`done`), or the turn could not run
 * or its send failed (`failed`).
 */
export type AgentTurnStatus = 'sending' | 'queued' | 'done' | 'failed';

/** The recorded result of one tool call. */
export interface ChatToolResult {
  /** The tool's output, when reported. */
  output: string | null;
  /** The tool's duration in milliseconds, when reported. */
  durationMs: number | null;
  /** Whether the tool call failed. */
  isError: boolean;
}

/**
 * One rendered piece of an agent response: answer text (TextDelta
 * chunks concatenated in order) or a tool call paired with its result.
 */
export type ChatSegment =
  | {
      /** A run of answer text. */
      kind: 'text';
      /** The text, byte for byte as the CLI streamed it. */
      text: string;
    }
  | {
      /** A tool call and its result. */
      kind: 'tool';
      /** The tool's name, when reported. */
      name: string | null;
      /** The call id pairing the call with its result. */
      callId: string | null;
      /** The call arguments, when reported as an object. */
      input: Record<string, unknown> | null;
      /** The paired result, or null while the call has not returned. */
      result: ChatToolResult | null;
    };

/** One user prompt in the conversation thread. */
export interface UserThreadEntry {
  /** Entry kind. */
  kind: 'user';
  /** Stable id for the list keys. */
  id: number;
  /** The prompt text. */
  text: string;
}

/** One agent response in the conversation thread. */
export interface AgentThreadEntry {
  /** Entry kind. */
  kind: 'agent';
  /** Stable id for the list keys. */
  id: number;
  /** The response's lifecycle state. */
  status: AgentTurnStatus;
  /** The rendered pieces, in stream order. */
  segments: readonly ChatSegment[];
  /** The prompt's 1-based queue place while it waits. */
  position: number | null;
  /** The turn's terminal facts, once it completed. */
  outcome: AgentTurnOutcome | null;
  /** The send or drain failure's sentence, when the turn could not run. */
  error: string | null;
  /** An info notice (an orphaned delivery), when present. */
  notice: string | null;
  /** Whether any event streamed into this response. */
  streamed: boolean;
  /**
   * The result record's whole text when a replay gap cut the deltas:
   * the CLI's text events stopped at the gap and this is the whole
   * reply, so it replaces the partial text instead of duplicating it.
   */
  answerOverride: string | null;
}

/** One entry of the conversation thread. */
export type ThreadEntry = UserThreadEntry | AgentThreadEntry;

/** The thread's pure state. */
export interface ChatThreadState {
  /** The entries, oldest first. */
  entries: readonly ThreadEntry[];
  /**
   * Response ids waiting to drain, FIFO: the runtime drains its queue
   * in order, so a drained outcome belongs to the first pending
   * response. A turn that failed to drain keeps its queue place and
   * stays pending (the runtime keeps the prompt queued too).
   */
  pending: readonly number[];
  /** The next stable entry id. */
  nextId: number;
}

/** The empty thread. */
export const EMPTY_THREAD: ChatThreadState = {
  entries: [],
  pending: [],
  nextId: 1,
};

/** A thread action: a prompt, a streamed event, a receipt or a drain report. */
export type ChatThreadAction =
  | {
      /** The user sent a prompt; the ids were drawn by the caller. */
      type: 'prompt';
      /** The prompt text. */
      text: string;
      /** The user entry's id. */
      userId: number;
      /** The agent response's id. */
      responseId: number;
    }
  | {
      /** One parsed event of the running turn. */
      type: 'event';
      /** The event. */
      event: AgentChatEvent;
    }
  | {
      /** The send receipt queued the prompt. */
      type: 'queued';
      /** The response the receipt belongs to. */
      responseId: number;
      /** The prompt's 1-based queue place. */
      position: number;
    }
  | {
      /** The send receipt carried the ran turn's outcome. */
      type: 'ran';
      /** The response the receipt belongs to. */
      responseId: number;
      /** The turn's outcome. */
      outcome: AgentTurnOutcome;
    }
  | {
      /** The send call failed before the turn could run. */
      type: 'send-failed';
      /** The response the failure belongs to. */
      responseId: number;
      /** The error the client reported. */
      error: string;
    }
  | {
      /** A queued turn drained; its whole outcome arrived at once. */
      type: 'drained';
      /** The turn's outcome. */
      outcome: AgentTurnOutcome;
    }
  | {
      /** A queued turn could not run; the prompt keeps its queue place. */
      type: 'drain-failed';
      /** The error the runtime reported. */
      error: string;
    };

/**
 * Returns the agent entry with the id, or undefined.
 * @param state The current thread.
 * @param id The response id.
 * @return The entry, or undefined.
 */
function findAgent(
  state: ChatThreadState,
  id: number
): AgentThreadEntry | undefined {
  const entry = state.entries.find(
    candidate => candidate.kind === 'agent' && candidate.id === id
  );
  return entry !== undefined && entry.kind === 'agent' ? entry : undefined;
}

/**
 * Maps the agent entry with the id through `fn`, leaving the rest.
 * @param state The current thread.
 * @param id The response id.
 * @param fn The update for the entry.
 * @return The next thread.
 */
function mapAgent(
  state: ChatThreadState,
  id: number,
  fn: (entry: AgentThreadEntry) => AgentThreadEntry
): ChatThreadState {
  return {
    ...state,
    entries: state.entries.map(entry =>
      entry.kind === 'agent' && entry.id === id ? fn(entry) : entry
    ),
  };
}

/**
 * Folds one event into the segments, pairing tool results with calls.
 * Exported for the execution surface, whose thread folds the same
 * event shapes the ACP host re-emits on the agent-event channel.
 * @param segments The segments so far.
 * @param event The event.
 * @return The next segments.
 */
export function foldOne(
  segments: readonly ChatSegment[],
  event: AgentChatEvent
): readonly ChatSegment[] {
  if ('TextDelta' in event) {
    const text = event.TextDelta;
    const last = segments[segments.length - 1];
    if (last !== undefined && last.kind === 'text') {
      // Concatenating the chunks reproduces the answer byte for byte.
      return [...segments.slice(0, -1), {kind: 'text', text: last.text + text}];
    }
    return [...segments, {kind: 'text', text}];
  }
  if ('ToolUse' in event) {
    const {name, call_id: callId, input} = event.ToolUse;
    return [...segments, {kind: 'tool', name, callId, input, result: null}];
  }
  if ('ToolResult' in event) {
    const {
      name,
      call_id: callId,
      output,
      duration_ms: durationMs,
      is_error: isError,
    } = event.ToolResult;
    const result: ChatToolResult = {output, durationMs, isError};
    // Pair with the latest open call: the ids match when both sides
    // report them, otherwise the latest open call takes it (a bare
    // Codex error line pairs with nothing and becomes its own entry).
    for (let index = segments.length - 1; index >= 0; index -= 1) {
      const segment = segments[index];
      if (segment === undefined || segment.kind !== 'tool') continue;
      if (segment.result !== null) continue;
      if (
        callId !== null &&
        segment.callId !== null &&
        callId !== segment.callId
      ) {
        continue;
      }
      const merged = [...segments];
      merged[index] = {...segment, result, name: segment.name ?? name};
      return merged;
    }
    return [...segments, {kind: 'tool', name, callId, input: null, result}];
  }
  // Init and Result carry no thread content: the session id and the
  // terminal record surface through the state line and the outcome.
  return segments;
}

/**
 * Folds a whole event list into the segments, in order.
 * @param segments The segments so far.
 * @param events The events, in stream order.
 * @return The next segments.
 */
function foldEvents(
  segments: readonly ChatSegment[],
  events: readonly AgentChatEvent[]
): readonly ChatSegment[] {
  let folded = segments;
  for (const event of events) {
    folded = foldOne(folded, event);
  }
  return folded;
}

/**
 * Lands a turn's outcome in its response: facts, override and state.
 * @param entry The response so far.
 * @param outcome The turn's outcome.
 * @return The response with its terminal facts.
 */
function applyOutcome(
  entry: AgentThreadEntry,
  outcome: AgentTurnOutcome
): AgentThreadEntry {
  const result = outcome.result;
  const answerOverride =
    result !== null && result.replay_gap && result.text !== null
      ? result.text
      : entry.answerOverride;
  return {...entry, outcome, status: 'done', answerOverride};
}

/**
 * Builds a fresh agent response entry.
 * @param id The response id.
 * @param patch Field overrides for the fresh entry.
 * @return The entry.
 */
function agentEntry(
  id: number,
  patch: Partial<AgentThreadEntry> = {}
): AgentThreadEntry {
  return {
    kind: 'agent',
    id,
    status: 'sending',
    segments: [],
    position: null,
    outcome: null,
    error: null,
    notice: null,
    streamed: false,
    answerOverride: null,
    ...patch,
  };
}

/**
 * Reduces the thread: prompts append a user entry and a response,
 * streamed events fold into the earliest response whose turn is
 * running, receipts resolve their own response, and drained outcomes
 * land on the first pending response (the runtime drains FIFO). An
 * event or delivery with nothing to belong to is never invented into
 * the thread; a drained outcome with nothing pending lands as its own
 * honest orphan entry instead of vanishing.
 * @param state The current thread.
 * @param action The action.
 * @return The next thread.
 */
export function chatThreadReducer(
  state: ChatThreadState,
  action: ChatThreadAction
): ChatThreadState {
  switch (action.type) {
    case 'prompt':
      return {
        ...state,
        entries: [
          ...state.entries,
          {kind: 'user', id: action.userId, text: action.text},
          agentEntry(action.responseId),
        ],
        nextId: state.nextId + 2,
      };
    case 'event': {
      // Events belong to the earliest response whose send call is still
      // in flight (the runtime runs one turn at a time, in order). An
      // event with no such response belongs to a turn this panel did
      // not start — its receipt carries the outcome there — so it is
      // dropped rather than invented.
      const target = state.entries.find(
        entry => entry.kind === 'agent' && entry.status === 'sending'
      );
      if (target === undefined || target.kind !== 'agent') return state;
      return mapAgent(state, target.id, entry => ({
        ...entry,
        segments: foldOne(entry.segments, action.event),
        streamed: true,
      }));
    }
    case 'queued': {
      const target = findAgent(state, action.responseId);
      if (target === undefined) return state;
      return {
        ...mapAgent(state, action.responseId, entry => ({
          ...entry,
          status: 'queued',
          position: action.position,
        })),
        pending: [...state.pending, action.responseId],
      };
    }
    case 'ran': {
      const target = findAgent(state, action.responseId);
      if (target === undefined) return state;
      // The ran turn's events streamed live, so the receipt carries
      // only the terminal facts; a receipt that arrives without the
      // stream (a late subscription) folds the events instead of
      // losing the answer.
      const segments = target.streamed
        ? target.segments
        : foldEvents(target.segments, action.outcome.events);
      return mapAgent(state, action.responseId, entry =>
        applyOutcome({...entry, segments}, action.outcome)
      );
    }
    case 'send-failed': {
      const target = findAgent(state, action.responseId);
      if (target === undefined) return state;
      return mapAgent(state, action.responseId, entry => ({
        ...entry,
        status: 'failed',
        error: translate('Couldn’t send the prompt: {{error}}', 'agent', {
          error: action.error,
        }),
      }));
    }
    case 'drained': {
      const [first, ...rest] = state.pending;
      if (first === undefined) {
        // An outcome for a turn this panel did not queue: it is real,
        // so it lands as its own honest entry instead of vanishing.
        // Drained turns do not stream deltas: the whole outcome folds
        // in at once.
        return {
          ...state,
          entries: [
            ...state.entries,
            applyOutcome(
              agentEntry(state.nextId, {
                notice: translate(
                  'A queued turn finished outside this panel’s thread.',
                  'agent'
                ),
                segments: foldEvents([], action.outcome.events),
              }),
              action.outcome
            ),
          ],
          nextId: state.nextId + 1,
        };
      }
      const target = findAgent(state, first);
      if (target === undefined) {
        return {...state, pending: rest};
      }
      // Drained turns do not stream deltas: their whole outcome folds
      // in at once.
      const segments = foldEvents(target.segments, action.outcome.events);
      return {
        ...mapAgent(state, first, entry =>
          applyOutcome({...entry, segments}, action.outcome)
        ),
        pending: rest,
      };
    }
    case 'drain-failed': {
      const [first, ...rest] = state.pending;
      if (first === undefined) {
        return {
          ...state,
          entries: [
            ...state.entries,
            agentEntry(state.nextId, {
              status: 'failed',
              error: translate(
                'A queued turn could not run: {{error}}.',
                'agent',
                {
                  error: action.error,
                }
              ),
            }),
          ],
          nextId: state.nextId + 1,
        };
      }
      const target = findAgent(state, first);
      if (target === undefined) {
        return {...state, pending: rest};
      }
      // The prompt keeps its queue place (the runtime keeps it queued
      // too), so the response stays pending: a later drain reports its
      // outcome to this same entry.
      return mapAgent(state, first, entry => ({
        ...entry,
        status: 'failed',
        error: translate(
          'The queued turn could not run: {{error}}. The prompt keeps its queue place.',
          'agent',
          {error: action.error}
        ),
      }));
    }
    default:
      return state;
  }
}

/** One note under an agent response: an error row or an info row. */
export interface TurnNote {
  /** The note's sentence. */
  text: string;
  /** Whether the note reads as an error. */
  tone: 'error' | 'info';
}

/**
 * Returns the notes one agent response carries: its failure sentence,
 * its notice, its queue place, and the outcome's honest facts — a turn
 * that never started, a result error, a stop, a nonzero exit, a cut at
 * the size limit, skipped stream lines.
 * @param entry The response.
 * @return The notes, in reading order.
 */
export function turnNotes(entry: ThreadEntry): readonly TurnNote[] {
  if (entry.kind !== 'agent') return [];
  const notes: TurnNote[] = [];
  if (entry.error !== null) {
    notes.push({text: entry.error, tone: 'error'});
  }
  if (entry.notice !== null) {
    notes.push({text: entry.notice, tone: 'info'});
  }
  if (entry.status === 'queued' && entry.position !== null) {
    notes.push({
      text: translate(
        'The prompt is queued at position {{position}}.',
        'agent',
        {
          position: entry.position,
        }
      ),
      tone: 'info',
    });
  }
  const outcome = entry.outcome;
  if (outcome !== null) {
    if (outcome.pre_session_failure !== null) {
      notes.push({
        text: translate('The turn never started: {{error}}', 'agent', {
          error: outcome.pre_session_failure,
        }),
        tone: 'error',
      });
    }
    const error = outcome.result?.error;
    if (error !== null && error !== undefined && error !== '') {
      notes.push({
        text: translate('The turn ended in error: {{error}}', 'agent', {error}),
        tone: 'error',
      });
    }
    if (outcome.stopped) {
      notes.push({
        text: translate('You stopped this turn.', 'agent'),
        tone: 'info',
      });
    }
    if (outcome.exit_code !== null && outcome.exit_code !== 0) {
      notes.push({
        text: translate('The CLI exited with code {{code}}.', 'agent', {
          code: outcome.exit_code,
        }),
        tone: 'info',
      });
    }
    if (outcome.truncated) {
      notes.push({
        text: translate('The output was cut at the size limit.', 'agent'),
        tone: 'info',
      });
    }
    if (outcome.ignored_events > 0) {
      notes.push({
        text:
          outcome.ignored_events === 1
            ? translate(
                '1 stream line was not understood and skipped.',
                'agent'
              )
            : translate(
                '{{count}} stream lines were not understood and skipped.',
                'agent',
                {
                  count: outcome.ignored_events,
                }
              ),
        tone: 'info',
      });
    }
  }
  return notes;
}

/**
 * Returns the session state sentence: the backend phrase when the
 * status is ready, then the chat's facts — phase, queue, turn count,
 * workdir and CLI session id — or the honest not-started sentence.
 * @param session The chat's state snapshot, or null before it starts.
 * @param status The resolved agent status, or null.
 * @return A complete sentence.
 */
export function sessionStateSentence(
  session: AgentChatState | null,
  status: AgentStatus | null
): string {
  const parts: string[] = [];
  if (status !== null && status.state === 'ready') {
    const profile = status.profile?.profile ?? null;
    parts.push(
      profile !== null
        ? translate(
            'The conversation runs {{backend}} with the {{profile}} profile.',
            'agent',
            {
              backend: backendLabel(status.backend),
              profile,
            }
          )
        : translate('The conversation runs {{backend}}.', 'agent', {
            backend: backendLabel(status.backend),
          })
    );
  }
  if (session === null) {
    parts.push(
      translate(
        'The session has not started. Send a prompt to start it.',
        'agent'
      )
    );
    return parts.join(' ');
  }
  parts.push(
    session.phase === 'running'
      ? translate('A turn is running.', 'agent')
      : translate('The session is idle.', 'agent')
  );
  if (session.queued > 0) {
    parts.push(
      session.queued === 1
        ? translate('1 prompt is queued.', 'agent')
        : translate('{{count}} prompts are queued.', 'agent', {
            count: session.queued,
          })
    );
  }
  parts.push(
    session.turns === 1
      ? translate('1 turn has run.', 'agent')
      : translate('{{count}} turns have run.', 'agent', {count: session.turns})
  );
  parts.push(
    translate('Turns run in {{workdir}}.', 'agent', {workdir: session.workdir})
  );
  if (session.cli_session_id !== null) {
    parts.push(
      translate('The CLI session is {{id}}.', 'agent', {
        id: session.cli_session_id,
      })
    );
  }
  return parts.join(' ');
}

/**
 * Returns the sentence an unavailable conversation shows: the source's
 * own detail when it gave one, else the honest reason sentence.
 * @param reason Why the conversation is unavailable.
 * @param detail The source's explanation, when it gave one.
 * @return A complete sentence.
 */
export function chatUnavailableSentence(
  reason: AgentUnavailableReason,
  detail: string | null
): string {
  return detail ?? translate(CHAT_UNAVAILABLE_SENTENCES[reason], 'agent');
}

/**
 * Returns the rail badge's label for the unread count. The sentences
 * carry full-sentence plural keys.
 * @param unread How many turns finished or failed unread.
 * @return Text such as `2 unread agent turns`.
 */
export function unreadBadgeLabel(unread: number): string {
  return unread === 1
    ? translate('1 unread agent turn', 'agent')
    : translate('{{count}} unread agent turns', 'agent', {count: unread});
}
