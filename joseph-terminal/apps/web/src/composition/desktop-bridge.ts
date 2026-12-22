/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Typed bridge to the Joseph desktop shell (Tauri 2).
 *
 * The shell marks the page with a frozen `window.__JOSEPH_DESKTOP__` object
 * and exposes its commands through the global Tauri API
 * (`window.__TAURI__.core.invoke`), and its agent chat events through
 * `window.__TAURI__.event.listen`. `detectDesktopBridge` returns null in a
 * plain browser, so callers keep their browser behavior. The command
 * contract is in docs/migration/DESKTOP.md ("Commands for the Terminal UI");
 * the agent chat payloads are the wire shapes the desktop's chat-session
 * module serializes for this window.
 */

import type {
  AgentAcpChatState,
  AgentAcpInfoUpdate,
  AgentAcpMessage,
  AgentAcpModeUpdate,
  AgentAcpPermissionOption,
  AgentAcpPermissionRequest,
  AgentAcpPlanEntry,
  AgentAcpPolicy,
  AgentAcpResolution,
  AgentAcpServerEvent,
  AgentAcpServerInfo,
  AgentAcpSessionMode,
  AgentAcpStatus,
  AgentAcpTurnReceipt,
  AgentAcpUsageUpdate,
  AgentBackend,
  AgentChatEvent,
  AgentChatMessage,
  AgentChatState,
  AgentSendReceipt,
  AgentTokenUsage,
  AgentTurnOutcome,
  AgentTurnResult,
} from '@joseph/contracts';

/** Operating system the desktop shell runs on. */
export type DesktopPlatform = 'linux' | 'macos' | 'windows';

/** Facts about the desktop shell (`window.__JOSEPH_DESKTOP__`). */
export interface DesktopInfo {
  /** Operating system. */
  platform: DesktopPlatform;
  /** Desktop app version. */
  version: string;
  /** Label of the primary modifier key. */
  primary_modifier: 'Cmd' | 'Ctrl';
  /** Whether browser-reserved key chords reach the page. */
  keeps_browser_reserved_keys: boolean;
}

/** Engine a session token belongs to. */
export type SessionKind = 'market' | 'execution';

/**
 * Workspace file chosen in the native open dialog: the V4 starter (0), a
 * workspace document (1) or the export envelope with drawings (2).
 */
export interface DesktopWorkspaceFile {
  /** Format the shell recognized. */
  format: 0 | 1 | 2;
  /** File text, unchanged. */
  text: string;
}

/** The agent backends the shell reports (`agent_status`). */
export type DesktopAgentBackend = 'claude' | 'codex' | 'hermes';

/**
 * The read-only agent bridge status (`agent_status`): the desktop
 * settings' agent selection, projected without running anything.
 */
export interface DesktopAgentStatus {
  /** Whether the user turned the bridge on. */
  enabled: boolean;
  /** The CLI the bridge runs. */
  kind: DesktopAgentBackend;
  /** The Hermes profile name, or null for the CLI's default profile. */
  hermes_profile: string | null;
  /** The configured CLI path, or null to search `PATH`. */
  binary: string | null;
  /** The deadline for one run, in seconds. */
  timeout_secs: number;
}

/**
 * Calls a desktop shell command (`window.__TAURI__.core.invoke`).
 * @param command Command name.
 * @param args Named arguments (camelCase, as Tauri maps them).
 * @return The command's result; rejects with the shell's error.
 */
export type DesktopInvoke = (
  command: string,
  args?: Record<string, unknown>
) => Promise<unknown>;

/** Globals the desktop shell defines on the page. */
export interface DesktopHost {
  /** Desktop marker set by the shell's init script. */
  __JOSEPH_DESKTOP__?: unknown;
  /** Global Tauri API. */
  __TAURI__?: unknown;
}

/**
 * Imports workspace file text the desktop shell opened (tray, launch
 * argument or LAN handoff).
 * @param text Workspace file text.
 */
export type DesktopImporter = (text: string) => void;

declare global {
  /** Page globals shared with the desktop shell. */
  interface Window extends DesktopHost {
    /** The Terminal's importer, which the shell calls when defined. */
    __JOSEPH_DESKTOP_IMPORT__?: DesktopImporter;
  }
}

/** A desktop shell command failed. */
export class DesktopCommandError extends Error {
  /**
   * @param command Command that failed.
   * @param message The shell's reason.
   */
  constructor(
    readonly command: string,
    message: string
  ) {
    super(message);
    this.name = 'DesktopCommandError';
  }
}

/** Platforms the shell reports. */
const PLATFORMS: readonly string[] = ['linux', 'macos', 'windows'];

/** Agent backends the shell reports. */
const AGENT_KINDS: readonly string[] = ['claude', 'codex', 'hermes'];

/**
 * Returns whether a value is a non-null object.
 * @param value Value to test.
 * @return True for objects (arrays included).
 */
function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null;
}

/**
 * Reads the shell's desktop facts, refusing anything malformed.
 * @param value `window.__JOSEPH_DESKTOP__` or a `desktop_info` result.
 * @return Desktop facts, or null when the value is not a desktop marker.
 */
export function readDesktopInfo(value: unknown): DesktopInfo | null {
  if (!isRecord(value)) return null;
  const {platform, version, primary_modifier, keeps_browser_reserved_keys} =
    value;
  if (
    typeof platform !== 'string' ||
    !PLATFORMS.includes(platform) ||
    typeof version !== 'string' ||
    (primary_modifier !== 'Cmd' && primary_modifier !== 'Ctrl') ||
    typeof keeps_browser_reserved_keys !== 'boolean'
  ) {
    return null;
  }
  return {
    // Checked against PLATFORMS just above.
    platform: platform as DesktopPlatform,
    version,
    primary_modifier,
    keeps_browser_reserved_keys,
  };
}

/**
 * Reads the shell's agent status, refusing anything malformed.
 * @param value An `agent_status` result.
 * @return The status, or null when the value is malformed.
 */
export function readDesktopAgentStatus(
  value: unknown
): DesktopAgentStatus | null {
  if (!isRecord(value)) return null;
  const {enabled, kind, hermes_profile, binary, timeout_secs} = value;
  if (
    typeof enabled !== 'boolean' ||
    typeof kind !== 'string' ||
    !AGENT_KINDS.includes(kind) ||
    (hermes_profile !== null && typeof hermes_profile !== 'string') ||
    (binary !== null && typeof binary !== 'string') ||
    typeof timeout_secs !== 'number' ||
    !Number.isFinite(timeout_secs)
  ) {
    return null;
  }
  return {
    enabled,
    // Checked against AGENT_KINDS just above.
    kind: kind as DesktopAgentBackend,
    hermes_profile,
    binary,
    timeout_secs,
  };
}

/** The channel carrying one parsed agent event of a running turn. */
export const AGENT_EVENT_CHANNEL = 'joseph-desktop://agent-event';

/**
 * The channel carrying the outcome of a turn that drained from the
 * queue; drained turns do not stream deltas, so their whole outcome
 * arrives at once.
 */
export const AGENT_TURN_FINISHED_CHANNEL =
  'joseph-desktop://agent-turn-finished';

/**
 * The channel carrying why a queued turn could not run; the prompt
 * keeps its queue place.
 */
export const AGENT_TURN_FAILED_CHANNEL = 'joseph-desktop://agent-turn-failed';

/**
 * The channel carrying a dangerous-command approval ask: the
 * `{chat_id, request}` payload filtered by the window on `chat_id`.
 */
export const ACP_PERMISSION_REQUEST_CHANNEL =
  'joseph-desktop://agent-permission-request';

/**
 * The channel closing an approval card: the
 * `{chat_id, request_id, resolution}` payload.
 */
export const ACP_PERMISSION_RESOLVED_CHANNEL =
  'joseph-desktop://agent-permission-resolved';

/**
 * The channel carrying usage, plan and session-mode updates: the
 * `{chat_id, update}` payload.
 */
export const ACP_INFO_CHANNEL = 'joseph-desktop://agent-acp-info';

/**
 * The channel carrying a chat's state snapshot on every transition:
 * the `{chat_id, state}` payload.
 */
export const ACP_SESSION_CHANNEL = 'joseph-desktop://agent-acp-session';

/**
 * The channel carrying the server's lifecycle: the `{event}` payload —
 * it carries no chat id, so every subscriber sees it.
 */
export const ACP_SERVER_CHANNEL = 'joseph-desktop://agent-acp-server';

/** The desktop shell's event API (`window.__TAURI__.event.listen`). */
export interface DesktopEventApi {
  /**
   * Subscribes to one channel.
   * @param channel Channel name.
   * @param handler Called with each event payload.
   * @return Disposer that unsubscribes.
   */
  listen(
    channel: string,
    handler: (payload: unknown) => void
  ): Promise<() => void>;
}

/**
 * Returns whether a value is a string.
 * @param value Value to test.
 * @return True for strings.
 */
function isText(value: unknown): value is string {
  return typeof value === 'string';
}

/**
 * Returns whether a value is a string or null.
 * @param value Value to test.
 * @return True for strings and null.
 */
function isNullableText(value: unknown): value is string | null {
  return value === null || isText(value);
}

/**
 * Returns whether a value is a non-negative integer (a wire count).
 * @param value Value to test.
 * @return True for non-negative integers.
 */
function isCount(value: unknown): value is number {
  return typeof value === 'number' && Number.isInteger(value) && value >= 0;
}

/**
 * Returns whether a value is a non-negative integer or null.
 * @param value Value to test.
 * @return True for non-negative integers and null.
 */
function isNullableCount(value: unknown): value is number | null {
  return value === null || isCount(value);
}

/**
 * Returns whether a value is an integer (an exit code; signals and
 * negatives exist).
 * @param value Value to test.
 * @return True for integers.
 */
function isCode(value: unknown): value is number {
  return typeof value === 'number' && Number.isInteger(value);
}

/**
 * Returns whether a value is an integer or null.
 * @param value Value to test.
 * @return True for integers and null.
 */
function isNullableCode(value: unknown): value is number | null {
  return value === null || isCode(value);
}

/**
 * Returns whether a value is a plain object or null (a wire JSON
 * object; arrays are not).
 * @param value Value to test.
 * @return True for plain objects and null.
 */
function isNullableObject(value: unknown): value is Record<string, unknown> {
  return value === null || (isRecord(value) && !Array.isArray(value));
}

/**
 * Reads the token usage of one turn, refusing anything malformed.
 * @param value A `tokens` field (null when unreported).
 * @return The usage, or null when unreported or malformed.
 */
function readDesktopTokenUsage(value: unknown): AgentTokenUsage | null {
  if (value === null) return null;
  if (!isRecord(value)) return null;
  const {input, output, total, cache_read, cache_write} = value;
  if (
    !isNullableCount(input) ||
    !isNullableCount(output) ||
    !isNullableCount(total) ||
    !isNullableCount(cache_read) ||
    !isNullableCount(cache_write)
  ) {
    return null;
  }
  return {input, output, total, cache_read, cache_write};
}

/**
 * Reads the terminal `result` record of one turn, refusing anything
 * malformed.
 * @param value A `Result` payload or a `result` field.
 * @return The record, or null when the value is malformed.
 */
export function readDesktopTurnResult(value: unknown): AgentTurnResult | null {
  if (!isRecord(value)) return null;
  const {
    session_id,
    exit_code,
    text,
    tokens,
    duration_ms,
    error,
    num_turns,
    replay_gap,
  } = value;
  if (
    !isNullableText(session_id) ||
    !isNullableCode(exit_code) ||
    !isNullableText(text) ||
    !isNullableCount(duration_ms) ||
    !isNullableText(error) ||
    !isNullableCount(num_turns) ||
    typeof replay_gap !== 'boolean'
  ) {
    return null;
  }
  const usage = readDesktopTokenUsage(tokens);
  if (tokens !== null && usage === null) return null;
  return {
    session_id,
    exit_code,
    text,
    tokens: usage,
    duration_ms,
    error,
    num_turns,
    replay_gap,
  };
}

/**
 * Reads one parsed agent event, refusing anything malformed. The wire
 * shape is serde's externally tagged union: an object with exactly one
 * known variant key.
 * @param value An `AgentEvent` as serialized for the web contract.
 * @return The event, or null when the value is malformed.
 */
export function readDesktopAgentEvent(value: unknown): AgentChatEvent | null {
  if (!isRecord(value)) return null;
  const keys = Object.keys(value);
  if (keys.length !== 1) return null;
  const [key] = keys;
  if (key === undefined) return null;
  const payload = value[key];
  switch (key) {
    case 'Init': {
      if (!isRecord(payload)) return null;
      const {model, session_id} = payload;
      if (!isNullableText(model) || !isNullableText(session_id)) return null;
      return {Init: {model, session_id}};
    }
    case 'TextDelta':
      return isText(payload) ? {TextDelta: payload} : null;
    case 'ToolUse': {
      if (!isRecord(payload)) return null;
      const {name, call_id, input} = payload;
      if (!isText(name) || !isNullableText(call_id)) return null;
      if (!isNullableObject(input)) return null;
      return {ToolUse: {name, call_id, input}};
    }
    case 'ToolResult': {
      if (!isRecord(payload)) return null;
      const {name, call_id, output, duration_ms, is_error} = payload;
      if (
        !isNullableText(name) ||
        !isNullableText(call_id) ||
        !isNullableText(output) ||
        !isNullableCount(duration_ms) ||
        typeof is_error !== 'boolean'
      ) {
        return null;
      }
      return {ToolResult: {name, call_id, output, duration_ms, is_error}};
    }
    case 'Result': {
      const result = readDesktopTurnResult(payload);
      return result === null ? null : {Result: result};
    }
    default:
      // An event type this slice does not know: protocol drift stays a
      // refusal instead of a guess.
      return null;
  }
}

/**
 * Reads the outcome of one completed turn, refusing anything
 * malformed.
 * @param value A `TurnOutcome` as serialized for the web contract.
 * @return The outcome, or null when the value is malformed.
 */
export function readDesktopTurnOutcome(
  value: unknown
): AgentTurnOutcome | null {
  if (!isRecord(value)) return null;
  const {
    events,
    result,
    exit_code,
    stderr,
    truncated,
    ignored_events,
    stopped,
    pre_session_failure,
  } = value;
  if (
    !Array.isArray(events) ||
    !isNullableCode(exit_code) ||
    !isText(stderr) ||
    typeof truncated !== 'boolean' ||
    !isCount(ignored_events) ||
    typeof stopped !== 'boolean' ||
    !isNullableText(pre_session_failure)
  ) {
    return null;
  }
  const parsed: AgentChatEvent[] = [];
  for (const event of events) {
    const read = readDesktopAgentEvent(event);
    if (read === null) return null;
    parsed.push(read);
  }
  const record = readDesktopTurnResult(result);
  if (result !== null && record === null) return null;
  return {
    events: parsed,
    result: record,
    exit_code,
    stderr,
    truncated,
    ignored_events,
    stopped,
    pre_session_failure,
  };
}

/**
 * Reads one chat session's state snapshot, refusing anything malformed.
 * @param value An `agent_session_start` or `agent_session_state` result.
 * @return The state, or null when the value is malformed.
 */
export function readDesktopChatState(value: unknown): AgentChatState | null {
  if (!isRecord(value)) return null;
  const {name, phase, queued, cli_session_id, turns, workdir} = value;
  if (
    !isText(name) ||
    (phase !== 'idle' && phase !== 'running') ||
    !isCount(queued) ||
    !isNullableText(cli_session_id) ||
    !isCount(turns) ||
    !isText(workdir)
  ) {
    return null;
  }
  return {name, phase, queued, cli_session_id, turns, workdir};
}

/**
 * Reads what an `agent_session_send` call returned, refusing anything
 * malformed.
 * @param value A `ChatSendReceipt` as serialized for the web contract.
 * @return The receipt, or null when the value is malformed.
 */
export function readDesktopSendReceipt(
  value: unknown
): AgentSendReceipt | null {
  if (!isRecord(value)) return null;
  const {receipt} = value;
  if (receipt === 'ran') {
    const outcome = readDesktopTurnOutcome(value.outcome);
    return outcome === null ? null : {receipt: 'ran', outcome};
  }
  if (receipt === 'queued') {
    const {position} = value;
    return isCount(position) ? {receipt: 'queued', position} : null;
  }
  return null;
}

/**
 * Reads one agent-event payload, refusing anything malformed.
 * @param value A `ChatEvent` payload from the event channel.
 * @return The chat id and event, or null when malformed.
 */
export function readDesktopAgentEventPayload(
  value: unknown
): {chatId: string; event: AgentChatEvent} | null {
  if (!isRecord(value)) return null;
  const {chat_id, event} = value;
  if (!isText(chat_id)) return null;
  const parsed = readDesktopAgentEvent(event);
  return parsed === null ? null : {chatId: chat_id, event: parsed};
}

/**
 * Reads one turn-finished payload, refusing anything malformed.
 * @param value A `ChatTurnFinished` payload from the event channel.
 * @return The chat id and outcome, or null when malformed.
 */
export function readDesktopTurnFinishedPayload(
  value: unknown
): {chatId: string; outcome: AgentTurnOutcome} | null {
  if (!isRecord(value)) return null;
  const {chat_id, outcome} = value;
  if (!isText(chat_id)) return null;
  const parsed = readDesktopTurnOutcome(outcome);
  return parsed === null ? null : {chatId: chat_id, outcome: parsed};
}

/**
 * Reads one turn-failed payload, refusing anything malformed.
 * @param value A `ChatTurnFailed` payload from the event channel.
 * @return The chat id and error, or null when malformed.
 */
export function readDesktopTurnFailedPayload(
  value: unknown
): {chatId: string; error: string} | null {
  if (!isRecord(value)) return null;
  const {chat_id, error} = value;
  return isText(chat_id) && isText(error) ? {chatId: chat_id, error} : null;
}

/**
 * Reads one permission option, refusing anything malformed.
 * @param value An `AcpPermissionOption` as serialized for the web contract.
 * @return The option, or null when the value is malformed.
 */
function readDesktopAcpPermissionOption(
  value: unknown
): AgentAcpPermissionOption | null {
  if (!isRecord(value)) return null;
  const {option_id, kind, name} = value;
  if (!isText(option_id) || !isText(kind) || !isText(name)) return null;
  return {option_id, kind, name};
}

/**
 * Reads one dangerous-command approval request, refusing anything
 * malformed. The command stays verbatim; the option set must be a
 * non-empty list the panel may answer with.
 * @param value An `AcpPermissionRequest` as serialized for the web contract.
 * @return The request, or null when the value is malformed.
 */
function readDesktopAcpPermissionRequest(
  value: unknown
): AgentAcpPermissionRequest | null {
  if (!isRecord(value)) return null;
  const {
    request_id,
    session_id,
    tool_call_id,
    kind,
    title,
    command,
    description,
    raw_input,
    options,
  } = value;
  if (
    !isCode(request_id) ||
    !isText(session_id) ||
    !isText(tool_call_id) ||
    !isNullableText(kind) ||
    !isNullableText(title) ||
    !isNullableText(command) ||
    !isNullableText(description) ||
    !Array.isArray(options)
  ) {
    return null;
  }
  if (!isNullableObject(raw_input)) return null;
  const parsedOptions: AgentAcpPermissionOption[] = [];
  for (const option of options) {
    const read = readDesktopAcpPermissionOption(option);
    // An unoffered option can never be answered: a malformed option set
    // makes the whole request malformed (the host denies fail-closed).
    if (read === null) return null;
    parsedOptions.push(read);
  }
  if (parsedOptions.length === 0) return null;
  return {
    request_id,
    session_id,
    tool_call_id,
    kind,
    title,
    command,
    description,
    raw_input,
    options: parsedOptions,
  };
}

/**
 * Reads how one approval card stopped pending, refusing anything
 * malformed. The user variant must carry the option id it chose.
 * @param value An `AcpResolution` as serialized for the web contract.
 * @return The resolution, or null when the value is malformed.
 */
function readDesktopAcpResolution(value: unknown): AgentAcpResolution | null {
  if (!isRecord(value)) return null;
  const {by, option_id} = value;
  if (by === 'user') {
    return isText(option_id) ? {by: 'user', option_id} : null;
  }
  if (by === 'timeout' || by === 'server_gone' || by === 'unmapped_session') {
    return {by};
  }
  return null;
}

/**
 * Reads one info update, refusing anything malformed. The union is
 * internally tagged on `kind`; each variant carries its own fields.
 * @param value An `AcpInfoUpdate` as serialized for the web contract.
 * @return The update, or null when the value is malformed.
 */
function readDesktopAcpInfoUpdate(value: unknown): AgentAcpInfoUpdate | null {
  if (!isRecord(value)) return null;
  const {kind} = value;
  if (kind === 'usage') {
    const usage = readDesktopAcpUsageUpdate(value);
    return usage === null ? null : {kind: 'usage', ...usage};
  }
  if (kind === 'plan') {
    const {entries} = value;
    if (!Array.isArray(entries)) return null;
    const parsed: AgentAcpPlanEntry[] = [];
    for (const entry of entries) {
      if (!isRecord(entry)) return null;
      const {content, priority, status} = entry;
      if (!isText(content) || !isText(priority) || !isText(status)) return null;
      parsed.push({content, priority, status});
    }
    return {kind: 'plan', entries: parsed};
  }
  if (kind === 'mode') {
    const mode = readDesktopAcpModeUpdate(value);
    return mode === null ? null : {kind: 'mode', ...mode};
  }
  return null;
}

/**
 * Reads the usage fields of an info update, refusing anything malformed.
 * @param value An info-update payload of kind `usage`.
 * @return The usage fields, or null when the value is malformed.
 */
function readDesktopAcpUsageUpdate(
  value: Record<string, unknown>
): AgentAcpUsageUpdate | null {
  const {used, size} = value;
  if (!isCount(used) || !isCount(size)) return null;
  // `cost` is arbitrary JSON when reported; serde always emits the key
  // (null when unreported), so a missing key is drift like a wrong one.
  if (!('cost' in value)) return null;
  return {used, size, cost: value.cost};
}

/**
 * Reads the mode fields of an info update, refusing anything malformed.
 * @param value An info-update payload of kind `mode`.
 * @return The mode fields, or null when the value is malformed.
 */
function readDesktopAcpModeUpdate(
  value: Record<string, unknown>
): AgentAcpModeUpdate | null {
  const {current_mode_id, available_modes} = value;
  if (!isText(current_mode_id) || !Array.isArray(available_modes)) return null;
  const parsed: AgentAcpSessionMode[] = [];
  for (const mode of available_modes) {
    if (!isRecord(mode)) return null;
    const {id, name, description} = mode;
    if (!isText(id) || !isText(name) || !isText(description)) return null;
    parsed.push({id, name, description});
  }
  return {current_mode_id, available_modes: parsed};
}

/**
 * Reads one ACP chat state snapshot, refusing anything malformed.
 * @param value An `AcpChatState` as serialized for the web contract.
 * @return The state, or null when the value is malformed.
 */
function readDesktopAcpChatState(value: unknown): AgentAcpChatState | null {
  if (!isRecord(value)) return null;
  const {
    chat_id,
    session_id,
    workdir,
    phase,
    mode,
    prompts_in_flight,
    pending_permissions,
    turns,
    ignored_updates,
    server_generation,
    reattached,
  } = value;
  if (
    !isText(chat_id) ||
    !isText(session_id) ||
    !isText(workdir) ||
    !isNullableText(mode) ||
    typeof reattached !== 'boolean' ||
    !isCount(prompts_in_flight) ||
    !isCount(pending_permissions) ||
    !isCount(turns) ||
    !isCount(ignored_updates) ||
    !isCount(server_generation)
  ) {
    return null;
  }
  if (
    phase !== 'idle' &&
    phase !== 'running' &&
    phase !== 'awaiting_approval'
  ) {
    return null;
  }
  return {
    chat_id,
    session_id,
    workdir,
    phase,
    mode,
    prompts_in_flight,
    pending_permissions,
    turns,
    ignored_updates,
    server_generation,
    reattached,
  };
}

/**
 * Reads one finished ACP turn's receipt, refusing anything malformed.
 * @param value An `AcpTurnReceipt` as serialized for the web contract.
 * @return The receipt, or null when the value is malformed.
 */
function readDesktopAcpTurnReceipt(value: unknown): AgentAcpTurnReceipt | null {
  if (!isRecord(value)) return null;
  const {stop_reason, usage} = value;
  if (!isText(stop_reason)) return null;
  const parsed = readDesktopTokenUsage(usage);
  if (usage !== null && parsed === null) return null;
  return {stop_reason, usage: parsed};
}

/**
 * Reads the handshake facts of the ACP server, refusing anything
 * malformed.
 * @param value An `AcpServerInfo` as serialized for the web contract.
 * @return The info, or null when the value is malformed.
 */
function readDesktopAcpServerInfo(value: unknown): AgentAcpServerInfo | null {
  if (!isRecord(value)) return null;
  const {name, version, protocol_version} = value;
  if (
    !isNullableText(name) ||
    !isNullableText(version) ||
    !isCode(protocol_version)
  ) {
    return null;
  }
  return {name, version, protocol_version};
}

/**
 * Reads the read-only ACP status, refusing anything malformed.
 * @param value An `agent_acp_status` result.
 * @return The status, or null when the value is malformed.
 */
function readDesktopAcpStatus(value: unknown): AgentAcpStatus | null {
  if (!isRecord(value)) return null;
  const {
    enabled,
    kind,
    hermes_profile,
    server_running,
    server_generation,
    agent,
    chats,
    stderr_tail,
  } = value;
  if (
    typeof enabled !== 'boolean' ||
    typeof kind !== 'string' ||
    !AGENT_KINDS.includes(kind) ||
    !isNullableText(hermes_profile) ||
    typeof server_running !== 'boolean' ||
    !isCount(server_generation) ||
    !Array.isArray(chats) ||
    !isText(stderr_tail)
  ) {
    return null;
  }
  for (const chat of chats) {
    if (!isText(chat)) return null;
  }
  if (agent !== null) {
    const info = readDesktopAcpServerInfo(agent);
    if (info === null) return null;
  }
  return {
    enabled,
    // Checked against AGENT_KINDS just above.
    kind: kind as AgentBackend,
    hermes_profile,
    server_running,
    server_generation,
    agent: agent === null ? null : readDesktopAcpServerInfo(agent),
    chats,
    stderr_tail,
  };
}

/**
 * Reads one server lifecycle event, refusing anything malformed.
 * @param value An `AgentAcpServerEvent` as serialized for the web contract.
 * @return The event, or null when the value is malformed.
 */
function readDesktopAcpServerEvent(value: unknown): AgentAcpServerEvent | null {
  if (!isRecord(value)) return null;
  const {event} = value;
  if (event === 'started') {
    const {generation, info} = value;
    if (!isCount(generation)) return null;
    const parsed = readDesktopAcpServerInfo(info);
    return parsed === null
      ? null
      : {event: 'started', generation, info: parsed};
  }
  if (event === 'gone') {
    const {generation, stderr} = value;
    if (!isCount(generation) || !isText(stderr)) return null;
    return {event: 'gone', generation, stderr};
  }
  return null;
}

/**
 * Reads the profile's approvals policy, refusing anything malformed.
 * @param value An `agent_acp_policy` result.
 * @return The policy, or null when the value is malformed.
 */
function readDesktopAcpPolicy(value: unknown): AgentAcpPolicy | null {
  if (!isRecord(value)) return null;
  const {
    profile,
    config_path,
    found,
    mode,
    timeout_secs,
    single_query_mode,
    cron_mode,
    unattended_mode,
    deny_globs,
    read_error,
  } = value;
  if (
    !isNullableText(profile) ||
    !isText(config_path) ||
    typeof found !== 'boolean' ||
    !isNullableText(mode) ||
    !isNullableCount(timeout_secs) ||
    !isNullableText(single_query_mode) ||
    !isNullableText(cron_mode) ||
    !isNullableText(unattended_mode) ||
    !Array.isArray(deny_globs) ||
    !isNullableText(read_error)
  ) {
    return null;
  }
  for (const glob of deny_globs) {
    if (!isText(glob)) return null;
  }
  return {
    profile,
    config_path,
    found,
    mode,
    timeout_secs,
    single_query_mode,
    cron_mode,
    unattended_mode,
    deny_globs,
    read_error,
  };
}

/**
 * Reads one permission-request payload, refusing anything malformed.
 * @param value A `PermissionRequestEvent` payload from the event channel.
 * @return The chat id and request, or null when malformed.
 */
export function readDesktopAcpPermissionRequestPayload(
  value: unknown
): {chatId: string; request: AgentAcpPermissionRequest} | null {
  if (!isRecord(value)) return null;
  const {chat_id, request} = value;
  if (!isText(chat_id)) return null;
  const parsed = readDesktopAcpPermissionRequest(request);
  return parsed === null ? null : {chatId: chat_id, request: parsed};
}

/**
 * Reads one approval-resolution payload, refusing anything malformed.
 * @param value A `PermissionResolvedEvent` payload from the event channel.
 * @return The chat id, request id and resolution, or null when malformed.
 */
export function readDesktopAcpPermissionResolvedPayload(
  value: unknown
): {chatId: string; requestId: number; resolution: AgentAcpResolution} | null {
  if (!isRecord(value)) return null;
  const {chat_id, request_id, resolution} = value;
  if (!isText(chat_id) || !isCode(request_id)) return null;
  const parsed = readDesktopAcpResolution(resolution);
  return parsed === null
    ? null
    : {chatId: chat_id, requestId: request_id, resolution: parsed};
}

/**
 * Reads one info payload, refusing anything malformed.
 * @param value An `AcpInfoEvent` payload from the event channel.
 * @return The chat id and update, or null when malformed.
 */
export function readDesktopAcpInfoPayload(
  value: unknown
): {chatId: string; update: AgentAcpInfoUpdate} | null {
  if (!isRecord(value)) return null;
  const {chat_id, update} = value;
  if (!isText(chat_id)) return null;
  const parsed = readDesktopAcpInfoUpdate(update);
  return parsed === null ? null : {chatId: chat_id, update: parsed};
}

/**
 * Reads one session-state payload, refusing anything malformed.
 * @param value An `AcpSessionEvent` payload from the event channel.
 * @return The chat id and state snapshot, or null when malformed.
 */
export function readDesktopAcpSessionPayload(
  value: unknown
): {chatId: string; state: AgentAcpChatState} | null {
  if (!isRecord(value)) return null;
  const {chat_id, state} = value;
  if (!isText(chat_id)) return null;
  const parsed = readDesktopAcpChatState(state);
  return parsed === null ? null : {chatId: chat_id, state: parsed};
}

/**
 * Reads one server-lifecycle payload, refusing anything malformed.
 * The payload carries no chat id: every subscriber sees it.
 * @param value An `AcpServerEventPayload` from the event channel.
 * @return The lifecycle event, or null when malformed.
 */
export function readDesktopAcpServerPayload(
  value: unknown
): {event: AgentAcpServerEvent} | null {
  if (!isRecord(value)) return null;
  const parsed = readDesktopAcpServerEvent(value.event);
  return parsed === null ? null : {event: parsed};
}

/**
 * Reads one permission request (exported for the reader tests).
 * @param value An `AcpPermissionRequest` as serialized for the contract.
 * @return The request, or null when malformed.
 */
export {readDesktopAcpPermissionRequest};

/**
 * Reads one approval resolution (exported for the reader tests).
 * @param value An `AcpResolution` as serialized for the contract.
 * @return The resolution, or null when malformed.
 */
export {readDesktopAcpResolution};

/**
 * Reads one info update (exported for the reader tests).
 * @param value An `AcpInfoUpdate` as serialized for the contract.
 * @return The update, or null when malformed.
 */
export {readDesktopAcpInfoUpdate};

/**
 * Reads one ACP chat state snapshot (exported for tests and the bridge).
 * @param value An `AcpChatState` as serialized for the contract.
 * @return The state, or null when malformed.
 */
export {readDesktopAcpChatState};

/**
 * Reads one turn receipt (exported for tests and the bridge).
 * @param value An `AcpTurnReceipt` as serialized for the contract.
 * @return The receipt, or null when malformed.
 */
export {readDesktopAcpTurnReceipt};

/**
 * Reads the read-only ACP status (exported for tests and the bridge).
 * @param value An `agent_acp_status` result.
 * @return The status, or null when malformed.
 */
export {readDesktopAcpStatus};

/**
 * Reads one server lifecycle event (exported for the reader tests).
 * @param value An `AgentAcpServerEvent` as serialized for the contract.
 * @return The event, or null when malformed.
 */
export {readDesktopAcpServerEvent};

/**
 * Reads the profile's approvals policy (exported for tests and the bridge).
 * @param value An `agent_acp_policy` result.
 * @return The policy, or null when malformed.
 */
export {readDesktopAcpPolicy};

/**
 * Returns the reason of a rejected command as text. Tauri rejects with the
 * command's error string; anything else is described.
 * @param reason Rejection value.
 * @return Reason text.
 */
function reasonText(reason: unknown): string {
  if (typeof reason === 'string' && reason) return reason;
  if (reason instanceof Error && reason.message) return reason.message;
  return 'The desktop app did not complete the request';
}

/** Commands of the desktop shell, typed. */
export class DesktopBridge {
  /**
   * @param info Desktop facts read from the page marker.
   * @param invoke Command transport (the global Tauri API; a fake in tests).
   * @param events Event transport (`window.__TAURI__.event`); null when
   *     the page does not expose it, and the chat subscription then
   *     refuses honestly.
   */
  constructor(
    readonly info: DesktopInfo,
    private readonly invoke: DesktopInvoke,
    private readonly events: DesktopEventApi | null = null
  ) {}

  /**
   * Returns the shell's current desktop facts (`desktop_info`).
   * @return Desktop facts.
   * @throws `DesktopCommandError` when the command fails or answers with
   *     something else.
   */
  async desktopInfo(): Promise<DesktopInfo> {
    const info = readDesktopInfo(await this.call('desktop_info'));
    if (!info) throw this.unexpected('desktop_info');
    return info;
  }

  /**
   * Returns the read-only agent bridge status (`agent_status`).
   * @return The status: whether the bridge is on and what it runs.
   * @throws `DesktopCommandError` when the command fails or answers with
   *     something else.
   */
  async agentStatus(): Promise<DesktopAgentStatus> {
    const status = readDesktopAgentStatus(await this.call('agent_status'));
    if (!status) throw this.unexpected('agent_status');
    return status;
  }

  /**
   * Starts the chat session `chatId` (`agent_session_start`). Starting
   * an existing chat keeps its continuity, queue and turn count.
   * @param chatId Chat id following the session-name rule.
   * @return The chat's state snapshot.
   * @throws `DesktopCommandError` when the command fails or answers with
   *     something else.
   */
  async agentSessionStart(chatId: string): Promise<AgentChatState> {
    const state = readDesktopChatState(
      await this.call('agent_session_start', {chatId})
    );
    if (!state) throw this.unexpected('agent_session_start');
    return state;
  }

  /**
   * Sends `prompt` to the chat session `chatId`
   * (`agent_session_send`). The turn streams its parsed events on the
   * agent event channels while it runs; the result carries the ran
   * turn's outcome or the prompt's queue place.
   * @param chatId Chat id.
   * @param prompt The prompt text.
   * @return The send receipt.
   * @throws `DesktopCommandError` when the command fails or answers with
   *     something else.
   */
  async agentSessionSend(
    chatId: string,
    prompt: string
  ): Promise<AgentSendReceipt> {
    const receipt = readDesktopSendReceipt(
      await this.call('agent_session_send', {chatId, prompt})
    );
    if (!receipt) throw this.unexpected('agent_session_send');
    return receipt;
  }

  /**
   * Stops the chat's running turn, best effort (`agent_session_stop`);
   * queued prompts stay queued.
   * @param chatId Chat id.
   * @return Whether a turn was running and was signalled.
   * @throws `DesktopCommandError` when the command fails or answers with
   *     something other than a boolean.
   */
  async agentSessionStop(chatId: string): Promise<boolean> {
    const stopped = await this.call('agent_session_stop', {chatId});
    if (typeof stopped !== 'boolean') {
      throw this.unexpected('agent_session_stop');
    }
    return stopped;
  }

  /**
   * Reads the chat session's state snapshot (`agent_session_state`).
   * @param chatId Chat id.
   * @return The state, or null when the chat was never started, was
   *     forgotten, or a settings change rebuilt the runtime.
   * @throws `DesktopCommandError` when the command fails or answers with
   *     something other than a state or null.
   */
  async agentSessionState(chatId: string): Promise<AgentChatState | null> {
    const value = await this.call('agent_session_state', {chatId});
    if (value === null) return null;
    const state = readDesktopChatState(value);
    if (!state) throw this.unexpected('agent_session_state');
    return state;
  }

  /**
   * Subscribes to the chat's three event channels and parses every
   * payload with the malformed-refusal readers. A malformed frame is
   * dropped rather than guessed: delivery stays disjoint (a ran turn's
   * outcome also travels in its send receipt), and protocol drift stays
   * visible as silence, never as invention.
   * @param handler Called with each parsed delivery: the chat id and the
   *     message.
   * @return Disposer that unsubscribes from every channel.
   * @throws `DesktopCommandError` when the page does not expose the
   *     event API or a subscription fails.
   */
  async subscribeAgentChat(
    handler: (chatId: string, message: AgentChatMessage) => void
  ): Promise<() => void> {
    const events = this.events;
    if (!events) {
      throw new DesktopCommandError(
        'agent_chat',
        'The desktop app does not expose the agent event channels; update the app'
      );
    }
    const disposers: Array<() => void> = [];
    try {
      disposers.push(
        await events.listen(AGENT_EVENT_CHANNEL, payload => {
          const delivery = readDesktopAgentEventPayload(payload);
          if (delivery) {
            handler(delivery.chatId, {
              kind: 'event',
              event: delivery.event,
            });
          }
        })
      );
      disposers.push(
        await events.listen(AGENT_TURN_FINISHED_CHANNEL, payload => {
          const delivery = readDesktopTurnFinishedPayload(payload);
          if (delivery) {
            handler(delivery.chatId, {
              kind: 'turn-finished',
              outcome: delivery.outcome,
            });
          }
        })
      );
      disposers.push(
        await events.listen(AGENT_TURN_FAILED_CHANNEL, payload => {
          const delivery = readDesktopTurnFailedPayload(payload);
          if (delivery) {
            handler(delivery.chatId, {
              kind: 'turn-failed',
              error: delivery.error,
            });
          }
        })
      );
    } catch (error: unknown) {
      // A partial subscription leaves no listeners behind.
      for (const dispose of disposers.splice(0)) {
        dispose();
      }
      throw error;
    }
    return () => {
      for (const dispose of disposers.splice(0)) {
        dispose();
      }
    };
  }

  /**
   * Returns the read-only ACP status (`agent_acp_status`): the server's
   * lifecycle facts, the chats the host knows and the server's capped
   * stderr tail. Never spawns the server.
   * @return The status.
   * @throws `DesktopCommandError` when the command fails or answers with
   *     something else.
   */
  async agentAcpStatus(): Promise<AgentAcpStatus> {
    const status = readDesktopAcpStatus(await this.call('agent_acp_status'));
    if (!status) throw this.unexpected('agent_acp_status');
    return status;
  }

  /**
   * Starts the chat `chatId` in the ACP transport (`agent_acp_start`).
   * The shell derives the chat's working folder and the ACP session;
   * starting an existing chat re-attaches to the stored session.
   * @param chatId Chat id following the session-name rule.
   * @return The chat's state snapshot.
   * @throws `DesktopCommandError` when the command fails or answers with
   *     something else.
   */
  async agentAcpStart(chatId: string): Promise<AgentAcpChatState> {
    const state = readDesktopAcpChatState(
      await this.call('agent_acp_start', {chatId})
    );
    if (!state) throw this.unexpected('agent_acp_start');
    return state;
  }

  /**
   * Sends `prompt` to the chat's ACP session and waits for the turn
   * (`agent_acp_send`). The turn's events stream on the ACP event
   * channels while it runs; a dangerous-command approval card pauses
   * the turn's deadline while it waits on the user.
   * @param chatId Chat id.
   * @param prompt The prompt text.
   * @return The turn receipt: the stop reason and the token counts.
   * @throws `DesktopCommandError` when the command fails or answers with
   *     something else.
   */
  async agentAcpSend(
    chatId: string,
    prompt: string
  ): Promise<AgentAcpTurnReceipt> {
    const receipt = readDesktopAcpTurnReceipt(
      await this.call('agent_acp_send', {chatId, prompt})
    );
    if (!receipt) throw this.unexpected('agent_acp_send');
    return receipt;
  }

  /**
   * Stops the chat's running turn, best effort (`agent_acp_stop`); the
   * protocol's cancel, so a pending approval card resolves too.
   * @param chatId Chat id.
   * @return Whether the chat had something to cancel.
   * @throws `DesktopCommandError` when the command fails or answers with
   *     something other than a boolean.
   */
  async agentAcpStop(chatId: string): Promise<boolean> {
    const stopped = await this.call('agent_acp_stop', {chatId});
    if (typeof stopped !== 'boolean') {
      throw this.unexpected('agent_acp_stop');
    }
    return stopped;
  }

  /**
   * Closes the chat's ACP session and forgets it (`agent_acp_close`).
   * @param chatId Chat id.
   * @return Whether the chat existed.
   * @throws `DesktopCommandError` when the command fails or answers with
   *     something other than a boolean.
   */
  async agentAcpClose(chatId: string): Promise<boolean> {
    const closed = await this.call('agent_acp_close', {chatId});
    if (typeof closed !== 'boolean') {
      throw this.unexpected('agent_acp_close');
    }
    return closed;
  }

  /**
   * Switches the chat's session mode (`agent_acp_set_mode`) — the
   * panel's explicit user action; the host never switches one on its
   * own. Sensitive paths always ask, in every mode.
   * @param chatId Chat id.
   * @param modeId The mode id (`default`, `accept_edits`, `dont_ask`).
   * @return The chat's state snapshot.
   * @throws `DesktopCommandError` when the command fails or answers with
   *     something else.
   */
  async agentAcpSetMode(
    chatId: string,
    modeId: string
  ): Promise<AgentAcpChatState> {
    const state = readDesktopAcpChatState(
      await this.call('agent_acp_set_mode', {chatId, modeId})
    );
    if (!state) throw this.unexpected('agent_acp_set_mode');
    return state;
  }

  /**
   * Reads the chat's ACP state snapshot (`agent_acp_state`).
   * @param chatId Chat id.
   * @return The state, or null when the chat was never started or was
   *     closed.
   * @throws `DesktopCommandError` when the command fails or answers with
   *     something other than a state or null.
   */
  async agentAcpState(chatId: string): Promise<AgentAcpChatState | null> {
    const value = await this.call('agent_acp_state', {chatId});
    if (value === null) return null;
    const state = readDesktopAcpChatState(value);
    if (!state) throw this.unexpected('agent_acp_state');
    return state;
  }

  /**
   * Reads the profile's approvals settings (`agent_acp_policy`).
   * Read-only: the panel displays the profile's stance and never
   * changes it.
   * @return The policy.
   * @throws `DesktopCommandError` when the command fails or answers with
   *     something else.
   */
  async agentAcpPolicy(): Promise<AgentAcpPolicy> {
    const policy = readDesktopAcpPolicy(await this.call('agent_acp_policy'));
    if (!policy) throw this.unexpected('agent_acp_policy');
    return policy;
  }

  /**
   * Answers one pending approval card (`agent_permission_respond`) with
   * one of the options the request offered. The host is fail-closed: a
   * wrong chat, an expired request or an unoffered option is rejected.
   * @param chatId Chat id.
   * @param requestId The JSON-RPC id the request carried.
   * @param optionId One of the request's offered option ids.
   * @throws `DesktopCommandError` when the host refuses the answer.
   */
  async agentPermissionRespond(
    chatId: string,
    requestId: number,
    optionId: string
  ): Promise<void> {
    const value = await this.call('agent_permission_respond', {
      chatId,
      requestId,
      optionId,
    });
    // `Result<(), String>` resolves to null on success; anything else is
    // drift the panel refuses rather than guesses.
    if (value !== null && value !== undefined) {
      throw this.unexpected('agent_permission_respond');
    }
  }

  /**
   * Subscribes to the ACP event channels and parses every payload with
   * the malformed-refusal readers: the approval ask and its resolution,
   * the info updates, the session-state snapshots and the server
   * lifecycle. The ACP host reuses the existing agent-event channel for
   * the turn streams, so this subscription also delivers the parsed
   * turn events. A malformed frame is dropped rather than guessed:
   * protocol drift stays visible as silence, never as invention.
   * @param handler Called with each parsed delivery: the chat id (null
   *     for server lifecycle messages, which carry no chat id) and the
   *     message.
   * @return Disposer that unsubscribes from every channel.
   * @throws `DesktopCommandError` when the page does not expose the
   *     event API or a subscription fails.
   */
  async subscribeAgentAcp(
    handler: (chatId: string | null, message: AgentAcpMessage) => void
  ): Promise<() => void> {
    const events = this.events;
    if (!events) {
      throw new DesktopCommandError(
        'agent_acp',
        'The desktop app does not expose the agent event channels; update the app'
      );
    }
    const disposers: Array<() => void> = [];
    try {
      disposers.push(
        await events.listen(AGENT_EVENT_CHANNEL, payload => {
          const delivery = readDesktopAgentEventPayload(payload);
          if (delivery) {
            handler(delivery.chatId, {kind: 'event', event: delivery.event});
          }
        })
      );
      disposers.push(
        await events.listen(ACP_PERMISSION_REQUEST_CHANNEL, payload => {
          const delivery = readDesktopAcpPermissionRequestPayload(payload);
          if (delivery) {
            handler(delivery.chatId, {
              kind: 'permission-request',
              request: delivery.request,
            });
          }
        })
      );
      disposers.push(
        await events.listen(ACP_PERMISSION_RESOLVED_CHANNEL, payload => {
          const delivery = readDesktopAcpPermissionResolvedPayload(payload);
          if (delivery) {
            handler(delivery.chatId, {
              kind: 'permission-resolved',
              requestId: delivery.requestId,
              resolution: delivery.resolution,
            });
          }
        })
      );
      disposers.push(
        await events.listen(ACP_INFO_CHANNEL, payload => {
          const delivery = readDesktopAcpInfoPayload(payload);
          if (delivery) {
            handler(delivery.chatId, {kind: 'info', update: delivery.update});
          }
        })
      );
      disposers.push(
        await events.listen(ACP_SESSION_CHANNEL, payload => {
          const delivery = readDesktopAcpSessionPayload(payload);
          if (delivery) {
            handler(delivery.chatId, {kind: 'session', state: delivery.state});
          }
        })
      );
      disposers.push(
        await events.listen(ACP_SERVER_CHANNEL, payload => {
          const delivery = readDesktopAcpServerPayload(payload);
          if (delivery) {
            handler(null, {kind: 'server', event: delivery.event});
          }
        })
      );
    } catch (error: unknown) {
      // A partial subscription leaves no listeners behind.
      for (const dispose of disposers.splice(0)) {
        dispose();
      }
      throw error;
    }
    return () => {
      for (const dispose of disposers.splice(0)) {
        dispose();
      }
    };
  }

  /**
   * Reads a session token from the OS keychain (`session_token_get`).
   * @param kind Engine the token belongs to.
   * @param origin http(s) origin of that engine.
   * @return Token, or null when none is stored.
   * @throws `DesktopCommandError` when the keychain is unavailable or the
   *     answer is not a string or null.
   */
  async getSessionToken(
    kind: SessionKind,
    origin: string
  ): Promise<string | null> {
    const token = await this.call('session_token_get', {kind, origin});
    if (token === null || typeof token === 'string') return token;
    throw this.unexpected('session_token_get');
  }

  /**
   * Stores a session token in the OS keychain (`session_token_set`).
   * @param kind Engine the token belongs to.
   * @param origin http(s) origin of that engine.
   * @param token Token (at most 2560 bytes).
   * @throws `DesktopCommandError` when the keychain refuses it.
   */
  async setSessionToken(
    kind: SessionKind,
    origin: string,
    token: string
  ): Promise<void> {
    await this.call('session_token_set', {kind, origin, token});
  }

  /**
   * Removes a session token from the OS keychain (`session_token_clear`).
   * @param kind Engine the token belongs to.
   * @param origin http(s) origin of that engine.
   * @throws `DesktopCommandError` when the keychain refuses it.
   */
  async clearSessionToken(kind: SessionKind, origin: string): Promise<void> {
    await this.call('session_token_clear', {kind, origin});
  }

  /**
   * Shows the native open dialog for a workspace file (`workspace_import`).
   * @return Chosen file, or null when the user cancels.
   * @throws `DesktopCommandError` when the file cannot be read or is not a
   *     workspace file.
   */
  async importWorkspace(): Promise<DesktopWorkspaceFile | null> {
    const file = await this.call('workspace_import');
    if (file === null) return null;
    if (
      isRecord(file) &&
      (file.format === 0 || file.format === 1 || file.format === 2) &&
      typeof file.text === 'string'
    ) {
      return {format: file.format, text: file.text};
    }
    throw this.unexpected('workspace_import');
  }

  /**
   * Shows the native save dialog and writes a workspace file
   * (`workspace_export`).
   * @param text Workspace file text.
   * @param fileName Suggested file name.
   * @return Path written, or null when the user cancels.
   * @throws `DesktopCommandError` when the file cannot be written or the
   *     text is not a workspace file.
   */
  async exportWorkspace(
    text: string,
    fileName?: string
  ): Promise<string | null> {
    const args: Record<string, unknown> = {text};
    if (fileName !== undefined) args.fileName = fileName;
    const path = await this.call('workspace_export', args);
    if (path === null || typeof path === 'string') return path;
    throw this.unexpected('workspace_export');
  }

  /**
   * Invokes a command, turning a rejection into `DesktopCommandError`.
   * @param command Command name.
   * @param args Named arguments.
   * @return Command result.
   * @throws `DesktopCommandError` with the shell's reason.
   */
  private async call(
    command: string,
    args?: Record<string, unknown>
  ): Promise<unknown> {
    try {
      return await (args === undefined
        ? this.invoke(command)
        : this.invoke(command, args));
    } catch (reason: unknown) {
      throw new DesktopCommandError(command, reasonText(reason));
    }
  }

  /**
   * Creates the error for an answer of the wrong shape.
   * @param command Command that answered.
   * @return Error to throw.
   */
  private unexpected(command: string): DesktopCommandError {
    return new DesktopCommandError(
      command,
      'The desktop app sent an unexpected answer; update the app'
    );
  }
}

/**
 * Returns the bridge when the page runs in the desktop shell.
 * @param host Page globals; defaults to `window` (none during server
 *     rendering).
 * @return Bridge, or null in a browser, during server rendering, or when
 *     the desktop marker or the Tauri API is missing or malformed. The
 *     event API is optional: without it the bridge keeps its commands
 *     and its chat subscription refuses honestly.
 */
export function detectDesktopBridge(
  host: DesktopHost | undefined = typeof window === 'undefined'
    ? undefined
    : window
): DesktopBridge | null {
  if (!host) return null;
  const info = readDesktopInfo(host.__JOSEPH_DESKTOP__);
  const tauri = host.__TAURI__;
  const core = isRecord(tauri) ? tauri.core : undefined;
  const invoke = isRecord(core) ? core.invoke : undefined;
  if (!info || typeof invoke !== 'function') return null;
  const event = isRecord(tauri) ? tauri.event : undefined;
  const listen = isRecord(event) ? event.listen : undefined;
  const events: DesktopEventApi | null =
    typeof listen === 'function'
      ? {
          listen: (channel, handler) =>
            // Called on `event` so the Tauri API keeps its receiver; the
            // handler receives the Tauri event object, so only the
            // payload is passed on.
            Promise.resolve(
              Reflect.apply(listen, event, [
                channel,
                (received: unknown) => {
                  handler(isRecord(received) ? received.payload : undefined);
                },
              ])
            ) as Promise<() => void>,
        }
      : null;
  return new DesktopBridge(
    info,
    (command, args) =>
      // Called on `core` so the Tauri API keeps its receiver.
      Promise.resolve(Reflect.apply(invoke, core, [command, args])),
    events
  );
}
