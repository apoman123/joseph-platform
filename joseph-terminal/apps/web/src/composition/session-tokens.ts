/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Market and Execution session tokens for the HTTP and
 * WebSocket clients.
 *
 * In a browser the only token is the build-time development token
 * (`NEXT_PUBLIC_DEV_TOKEN`); a saved token stays in memory for the page's
 * lifetime and never reaches browser storage. In the desktop app each
 * engine's token lives in the OS keychain under the engine's origin, and a
 * stored token takes precedence over the development token.
 */

import type {DesktopBridge, SessionKind} from './desktop-bridge';
import type {TerminalConfig} from './env';

/**
 * Supplies a token now, or a promise while the keychain is still read.
 * @return Bearer token, or null when signed out.
 */
export type TokenProvider = () => string | null | Promise<string | null>;

/** Session tokens per engine. */
export interface SessionTokens {
  /** Where saved tokens are kept. */
  readonly storage: 'keychain' | 'memory';
  /**
   * Returns the token for HTTP clients: the value once known, or a promise
   * while the desktop keychain is read at startup.
   * @param kind Engine.
   * @return Token, null, or a promise of either.
   */
  token(kind: SessionKind): string | null | Promise<string | null>;
  /**
   * Returns the token known now (the development token while the keychain
   * is still read); for callers that cannot wait, such as WebSocket URLs.
   * @param kind Engine.
   * @return Token, or null.
   */
  current(kind: SessionKind): string | null;
  /**
   * Saves a token: in the OS keychain on desktop, in memory otherwise.
   * @param kind Engine.
   * @param token Bearer token.
   * @return Resolves once saved.
   * @throws `Error` on desktop when the engine has no http(s) origin or the
   *     keychain refuses the token.
   */
  save(kind: SessionKind, token: string): Promise<void>;
  /**
   * Forgets a saved token (sign-out); the development token, if any,
   * applies again.
   * @param kind Engine.
   * @return Resolves once removed.
   * @throws `Error` on desktop when the keychain refuses the removal.
   */
  forget(kind: SessionKind): Promise<void>;
  /**
   * Returns a provider bound to one engine, for `getToken` options.
   * @param kind Engine.
   * @return Token provider.
   */
  provider(kind: SessionKind): TokenProvider;
}

/** Options for `createSessionTokens`. */
export interface SessionTokenOptions {
  /** Desktop bridge; null in a browser. */
  desktop: DesktopBridge | null;
  /**
   * Reports a keychain read that failed at startup (the development token
   * applies instead).
   * @param message Text for the user.
   */
  onError?: (message: string) => void;
}

/** Engines with session tokens. */
const KINDS: readonly SessionKind[] = ['market', 'execution'];

/**
 * Returns the http(s) origin of an engine URL, the keychain entry's key.
 * @param url Engine REST base URL.
 * @return Origin such as `https://market.example:8443`, or null when the
 *     URL is unset, relative or not http(s).
 */
export function sessionOrigin(url: string | null): string | null {
  if (!url) return null;
  try {
    const parsed = new URL(url);
    return parsed.protocol === 'http:' || parsed.protocol === 'https:'
      ? parsed.origin
      : null;
  } catch {
    // Not an absolute URL (such as a same-origin path): no keychain entry.
    return null;
  }
}

/**
 * Returns the REST base URL of an engine.
 * @param config Terminal configuration.
 * @param kind Engine.
 * @return URL, or null when not configured.
 */
function engineUrl(config: TerminalConfig, kind: SessionKind): string | null {
  return kind === 'market' ? config.marketApiUrl : config.executionApiUrl;
}

/**
 * Creates the session tokens. On desktop, reading each configured engine's
 * keychain entry starts at once.
 * @param config Terminal configuration (engine URLs and development token).
 * @param options Desktop bridge and error reporting.
 * @return Session tokens.
 */
export function createSessionTokens(
  config: TerminalConfig,
  options: SessionTokenOptions
): SessionTokens {
  const fallback = config.devToken;
  const saved = new Map<SessionKind, string>();
  const loading = new Map<SessionKind, Promise<string | null>>();
  const desktop = options.desktop;
  const current = (kind: SessionKind): string | null =>
    saved.get(kind) ?? fallback;
  // Each write bumps the generation, so a keychain read that finishes after
  // a save or a sign-out does not overwrite it.
  const generation = new Map<SessionKind, number>();
  const bump = (kind: SessionKind) =>
    void generation.set(kind, (generation.get(kind) ?? 0) + 1);

  if (desktop) {
    for (const kind of KINDS) {
      const origin = sessionOrigin(engineUrl(config, kind));
      if (!origin) continue;
      const started = generation.get(kind) ?? 0;
      const read = desktop.getSessionToken(kind, origin).then(
        token => {
          if ((generation.get(kind) ?? 0) === started && token) {
            saved.set(kind, token);
          }
        },
        (error: unknown) => {
          const reason = error instanceof Error ? error.message : '';
          options.onError?.(
            `The ${kind} session token couldn’t be read from the OS keychain${reason ? `: ${reason}` : ''}.`
          );
        }
      );
      loading.set(
        kind,
        read.then(() => {
          loading.delete(kind);
          return current(kind);
        })
      );
    }
  }

  /**
   * Returns the keychain origin of an engine for a write.
   * @param kind Engine.
   * @return Origin.
   * @throws `Error` when the engine has no http(s) origin.
   */
  const originFor = (kind: SessionKind): string => {
    const origin = sessionOrigin(engineUrl(config, kind));
    if (!origin) {
      throw new Error(
        `The ${kind} engine has no http(s) URL to save a session token for.`
      );
    }
    return origin;
  };

  const tokens: SessionTokens = {
    storage: desktop ? 'keychain' : 'memory',
    token: kind => loading.get(kind) ?? current(kind),
    current,
    async save(kind, token) {
      if (desktop) await desktop.setSessionToken(kind, originFor(kind), token);
      bump(kind);
      saved.set(kind, token);
    },
    async forget(kind) {
      if (desktop) await desktop.clearSessionToken(kind, originFor(kind));
      bump(kind);
      saved.delete(kind);
    },
    provider: kind => () => tokens.token(kind),
  };
  return tokens;
}
