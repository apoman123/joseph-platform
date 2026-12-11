/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Runs a screen (`ScreenerClient.run`) and polls it until it
 * completes, fails or is cancelled; cancels it and retries its failed
 * instruments.
 */

'use client';
import type {ScreenInput, ScreenJob, ScreenerClient} from '@joseph/contracts';
import {useCallback, useEffect, useRef, useState} from 'react';
import {errorMessage} from '../trading/ui/hooks';

/** Poll interval while a screen runs. */
export const SCREEN_POLL_MS = 1000;

/** State and controls of one screen. */
export interface ScreenJobState {
  /** Latest job state, or null before the first screen. */
  job: ScreenJob | null;
  /** Message of the last failed request, or null. */
  error: string | null;
  /** Whether the screen is pending or running. */
  running: boolean;
  /**
   * Starts a new screen, replacing the current one.
   * @param body The screen.
   * @return Resolves once it was submitted (or refused).
   */
  start(body: ScreenInput): Promise<void>;
  /**
   * Cancels the running screen, keeping its rows.
   * @return Resolves after the request.
   */
  cancel(): Promise<void>;
  /**
   * Evaluates the finished screen's failed instruments again.
   * @return Resolves after the request.
   */
  retry(): Promise<void>;
}

/**
 * Tells whether a screen is still working.
 * @param job Job or null.
 * @return True while pending or running.
 */
export function isWorking(job: ScreenJob | null): boolean {
  return !!job && (job.status === 'pending' || job.status === 'running');
}

/**
 * Submits screens and polls the active one.
 * @param screener Screener client.
 * @param pollMs Poll interval.
 * @return Screen state and controls.
 */
export function useScreenJob(
  screener: ScreenerClient,
  pollMs: number = SCREEN_POLL_MS
): ScreenJobState {
  const [job, setJob] = useState<ScreenJob | null>(null);
  const [error, setError] = useState<string | null>(null);
  // The latest submission wins; older polls are ignored.
  const current = useRef<string | null>(null);
  useEffect(() => {
    if (!job || !isWorking(job)) return;
    let alive = true;
    const timer = setTimeout(() => {
      screener.status(job.job_id).then(
        next => {
          if (alive && current.current === next.job_id) setJob(next);
        },
        (err: unknown) => {
          if (alive) setError(errorMessage(err));
        }
      );
    }, pollMs);
    return () => {
      alive = false;
      clearTimeout(timer);
    };
  }, [screener, job, pollMs]);
  const start = useCallback(
    async (body: ScreenInput) => {
      setError(null);
      try {
        const next = await screener.run(body);
        current.current = next.job_id;
        setJob(next);
      } catch (err) {
        setError(errorMessage(err));
      }
    },
    [screener]
  );
  const cancel = useCallback(async () => {
    if (!job) return;
    try {
      setJob(await screener.cancel(job.job_id));
    } catch (err) {
      setError(errorMessage(err));
    }
  }, [screener, job]);
  const retry = useCallback(async () => {
    if (!job) return;
    setError(null);
    try {
      setJob(await screener.retry(job.job_id));
    } catch (err) {
      setError(errorMessage(err));
    }
  }, [screener, job]);
  return {job, error, running: isWorking(job), start, cancel, retry};
}
