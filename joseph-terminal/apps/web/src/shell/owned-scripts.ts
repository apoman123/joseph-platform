/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The owned-script calls the editor, the indicator library
 * and the settings dialog make: `PythonClient` against the Market service,
 * or the DEMO store in DEMO mode.
 */

import type {PythonClient} from '@joseph/contracts';

/** The owned-script calls of the Terminal. */
export type OwnedScriptsClient = Pick<
  PythonClient,
  | 'list'
  | 'get'
  | 'validate'
  | 'save'
  | 'importScripts'
  | 'archive'
  | 'run'
  | 'alerts'
  | 'saveAlert'
  | 'deleteAlert'
  | 'scan'
  | 'scanStatus'
  | 'cancelScan'
>;
