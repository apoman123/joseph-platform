/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview A plain stand-in for the CodeMirror code view in jsdom unit
 * tests (`vi.mock('./editor/code-editor', ...)`): a textarea with the same
 * label and callbacks, the diagnostics as data, and buttons that send the
 * editor commands. The real view is covered by the Playwright suites.
 */

import type {ReactElement} from 'react';
import type {CodeEditorProps} from './code-editor';

/**
 * Renders the stand-in code view.
 * @param props The real view's properties.
 * @return A textarea, the marked lines and command buttons.
 */
export function CodeEditor(props: CodeEditorProps): ReactElement {
  return (
    <div data-language={props.language}>
      <textarea
        aria-label={props.label}
        value={props.value}
        readOnly={props.readOnly}
        onChange={event => void props.onChange(event.target.value)}
      />
      <output data-testid="marked-lines">
        {props.diagnostics.map(item => item.line).join(',')}
      </output>
      <button type="button" onClick={() => void props.onCommand('editor.save')}>
        Stub save key
      </button>
      <button type="button" onClick={() => void props.onCommand('editor.run')}>
        Stub run key
      </button>
    </div>
  );
}
