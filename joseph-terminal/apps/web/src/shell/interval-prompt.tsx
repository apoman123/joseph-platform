/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The interval prompt: typing a number on the chart opens
 * it with that number, as on TradingView and in OpenTern. Typing goes on
 * in its field (`15`, `4h`, `D`, `W`, `1M`); Enter changes the active
 * chart's interval, Escape closes it.
 */

'use client';
import {parseInstrumentId, type ChartState} from '@joseph/contracts';
import {
  activeChart,
  offeredTimeframes,
  parseTimeframeInput,
} from '@joseph/terminal-shell';
import {useEffect, useRef, type ReactElement} from 'react';
import {createPortal} from 'react-dom';
import {useTranslation} from 'react-i18next';
import {useStore} from './react-bindings';
import {useRuntime} from './runtime-context';
import {useVenueCapabilities} from './venue-capabilities';

/**
 * Renders the interval prompt while it is open.
 * @return Dialog, or null when closed.
 */
export function IntervalPrompt(): ReactElement | null {
  const runtime = useRuntime();
  const text = useStore(runtime.intervalPrompt);
  const workspace = useStore(runtime.workspace);
  if (text === null) return null;
  return <IntervalDialog text={text} chart={activeChart(workspace)} />;
}

/**
 * Renders the open prompt for one chart.
 * @param props Typed text and the chart it changes.
 * @return Modal dialog.
 */
function IntervalDialog({
  text,
  chart,
}: {
  text: string;
  chart: ChartState;
}): ReactElement {
  const runtime = useRuntime();
  const {t} = useTranslation('shell');
  const field = useRef<HTMLInputElement>(null);
  const capabilities = useVenueCapabilities(
    runtime,
    parseInstrumentId(chart.instrument_id).venue
  );
  const parsed = text.trim()
    ? parseTimeframeInput(text, offeredTimeframes(capabilities))
    : null;
  const close = () => void runtime.intervalPrompt.set(null);
  useEffect(() => {
    const input = field.current;
    if (!input) return;
    input.focus();
    // The caret goes after the digit that opened the prompt.
    input.setSelectionRange(input.value.length, input.value.length);
  }, []);
  return createPortal(
    <div
      className="interval-prompt__backdrop"
      onPointerDown={event => {
        if (event.target === event.currentTarget) close();
      }}
    >
      <div
        className="interval-prompt"
        role="dialog"
        aria-modal="true"
        aria-labelledby="interval-prompt-title"
        data-testid="interval-prompt"
      >
        <form
          onSubmit={event => {
            event.preventDefault();
            if (!parsed?.ok) return;
            runtime.dispatch({
              type: 'setTimeframe',
              chartId: chart.chart_id,
              timeframe: parsed.timeframe,
            });
            close();
          }}
        >
          <label
            id="interval-prompt-title"
            className="j-label"
            htmlFor="interval-prompt-input"
          >
            {t('Change interval')}
          </label>
          <input
            ref={field}
            id="interval-prompt-input"
            className="j-input"
            autoComplete="off"
            spellCheck={false}
            value={text}
            aria-invalid={parsed && !parsed.ok ? true : undefined}
            aria-describedby="interval-prompt-hint"
            onChange={event =>
              void runtime.intervalPrompt.set(event.target.value)
            }
            onKeyDown={event => {
              event.stopPropagation();
              if (event.key === 'Escape') {
                event.preventDefault();
                close();
              }
            }}
          />
          <p
            id="interval-prompt-hint"
            className="interval-prompt__hint"
            role="status"
          >
            {parsed === null
              ? t('Like 15, 4h, D, W or 1M')
              : parsed.ok
                ? t('Press Enter for {{timeframe}}', {
                    timeframe: parsed.timeframe,
                  })
                : parsed.error}
          </p>
        </form>
      </div>
    </div>,
    document.body
  );
}
