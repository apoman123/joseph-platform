/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The DEMO execution client's error factory: an `ApiError`
 * with a contract error body, as the engine would send.
 */

import {ApiError, type ErrorCode} from '@joseph/contracts';

/**
 * Builds an `ApiError` with a contract error body, as the engine would send.
 * @param status HTTP status the engine answers with.
 * @param code Contract error code.
 * @param message User-facing message.
 * @return Error with trace id `demo`, not retryable and no field errors.
 */
export function apiError(
  status: number,
  code: ErrorCode,
  message: string
): ApiError {
  return new ApiError(status, {
    code,
    message,
    trace_id: 'demo',
    retryable: false,
    field_errors: [],
  });
}
