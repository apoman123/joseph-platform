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
 * (`window.__TAURI__.core.invoke`). `detectDesktopBridge` returns null in a
 * plain browser, so callers keep their browser behavior. The command
 * contract is in docs/migration/DESKTOP.md ("Commands for the Terminal UI").
 */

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
   */
  constructor(
    readonly info: DesktopInfo,
    private readonly invoke: DesktopInvoke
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
 *     the desktop marker or the Tauri API is missing or malformed.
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
  return new DesktopBridge(info, (command, args) =>
    // Called on `core` so the Tauri API keeps its receiver.
    Promise.resolve(Reflect.apply(invoke, core, [command, args]))
  );
}
