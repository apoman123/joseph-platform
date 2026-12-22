/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Status bar, toasts and command palette.
 *
 * The palette is a modal `role="dialog"`. Its search input takes focus on
 * open and keeps it: Up/Down move the highlighted option (`aria-selected`,
 * wrapping at the ends), Enter runs it, Escape or a press outside closes
 * the palette. Toasts are announced politely through `role="status"`.
 */

'use client';
import {zoneAbbreviation} from '@joseph/chart-core';
import {
  EXCHANGE_HOURS,
  isExchangeCalendar,
  zonedParts,
} from '@joseph/contracts';
import {
  activeChart,
  comboLabel,
  filterPalette,
  resolveChartSettings,
} from '@joseph/terminal-shell';
import {useEffect, useMemo, useRef, useState, type ReactElement} from 'react';
import {useTranslation} from 'react-i18next';
import {localTimeZone, timeZoneChoices} from './chart-appearance';
import {useStore} from './react-bindings';
import {useRuntime} from './runtime-context';
import {isMacPlatform} from './shortcuts';
import {SlotInline} from './slot-host';

/**
 * Formats a clock time in a zone.
 * @param nowMs Instant (UTC ms).
 * @param timeZone IANA zone.
 * @return `HH:MM:SS ZONE`, e.g. `14:03:05 UTC` or `19:33:05 Kolkata`.
 */
export function formatClock(nowMs: number, timeZone: string): string {
  const p = zonedParts(nowMs, timeZone);
  const pad = (value: number) => String(value).padStart(2, '0');
  return `${pad(p.hour)}:${pad(p.minute)}:${pad(p.second)} ${zoneAbbreviation(timeZone)}`;
}

/**
 * Renders the clock: the time in the active chart's time zone, updated
 * every second. Pressing it picks the chart's time zone (exchange, UTC,
 * the browser's or a city), as Chart settings → Symbol does.
 * @return Clock with its time zone picker.
 */
function ChartClock(): ReactElement {
  const runtime = useRuntime();
  const {t} = useTranslation('shell');
  const workspace = useStore(runtime.workspace);
  const calendars = useStore(runtime.chartCalendars);
  const [now, setNow] = useState(() => Date.now());
  const [open, setOpen] = useState(false);
  const root = useRef<HTMLSpanElement>(null);
  useEffect(() => {
    const timer = setInterval(() => void setNow(Date.now()), 1000);
    return () => void clearInterval(timer);
  }, []);
  useEffect(() => {
    if (!open) return;
    const onDown = (event: PointerEvent) => {
      if (!root.current?.contains(event.target as Node)) setOpen(false);
    };
    const onKey = (event: KeyboardEvent) => {
      if (event.key === 'Escape') setOpen(false);
    };
    window.addEventListener('pointerdown', onDown);
    window.addEventListener('keydown', onKey);
    return () => {
      window.removeEventListener('pointerdown', onDown);
      window.removeEventListener('keydown', onKey);
    };
  }, [open]);
  const chart = activeChart(workspace);
  const setting = resolveChartSettings(chart.settings).symbol.time_zone;
  const calendarId = calendars[chart.chart_id];
  const exchangeZone =
    calendarId && isExchangeCalendar(calendarId)
      ? EXCHANGE_HOURS[calendarId].timeZone
      : null;
  const zone =
    setting === 'exchange'
      ? (exchangeZone ?? 'UTC')
      : setting === 'local'
        ? localTimeZone()
        : setting;
  const choices = timeZoneChoices(
    exchangeZone
      ? t('Exchange ({{zone}})', {zone: zoneAbbreviation(exchangeZone)})
      : t('Exchange (UTC)')
  );
  const close = () => void setOpen(false);
  return (
    <span className="statusbar__item" ref={root}>
      <button
        type="button"
        className="statusbar__clock j-tabular"
        aria-label={t('Time zone: {{time}}', {time: formatClock(now, zone)})}
        aria-haspopup="listbox"
        aria-expanded={open}
        data-testid="clock"
        onClick={() => void setOpen(value => !value)}
      >
        {formatClock(now, zone)}
      </button>
      {open && (
        // Fixed, because the status bar clips what overflows it.
        <div
          className="clock-menu j-menu"
          role="listbox"
          aria-label={t('Chart time zone')}
          data-testid="time-zone-menu"
        >
          {choices.map(choice => (
            <button
              key={choice.value}
              type="button"
              role="option"
              aria-selected={choice.value === setting}
              className="j-menu__item"
              data-testid={`time-zone-${choice.value}`}
              onClick={() => {
                runtime.dispatch({
                  type: 'patchChartSettings',
                  chartId: chart.chart_id,
                  patch: {symbol: {time_zone: choice.value}},
                });
                close();
              }}
            >
              {choice.label}
            </button>
          ))}
        </div>
      )}
    </span>
  );
}

/**
 * Renders the status bar: status-bar slot items (venue health), the DEMO
 * notice, the clock and the attribution links.
 * @return Footer element.
 */
export function StatusBar(): ReactElement {
  const runtime = useRuntime();
  const {t} = useTranslation('shell');
  return (
    <footer className="statusbar">
      <SlotInline slot="status-bar" />
      {runtime.clients.demo && (
        <span className="statusbar__item statusbar__demo">
          {t('Demo mode: synthetic prices, simulated paper broker')}
        </span>
      )}
      <span className="statusbar__grow" />
      <ChartClock />
      <a
        className="statusbar__item"
        href="https://www.tradingview.com/lightweight-charts/"
        target="_blank"
        rel="noreferrer"
      >
        {t('Charts by TradingView Lightweight Charts™')}
      </a>
      <a className="statusbar__item" href="/notices">
        {t('Licenses')}
      </a>
    </footer>
  );
}

/**
 * Renders the toast stack.
 * @return Live region holding the current toasts.
 */
export function Toasts(): ReactElement {
  const runtime = useRuntime();
  const toasts = useStore(runtime.toasts);
  return (
    <div className="toasts" role="status" aria-live="polite">
      {toasts.map(toast => (
        <div key={toast.id} className={`toast toast--${toast.tone}`}>
          {toast.message}
        </div>
      ))}
    </div>
  );
}

/**
 * Renders the command palette dialog while it is open.
 * @return Palette, or null while closed.
 */
export function CommandPalette(): ReactElement | null {
  const runtime = useRuntime();
  const {t} = useTranslation('shell');
  const state = useStore(runtime.palette);
  const input = useRef<HTMLInputElement>(null);
  // The registries are mutable, not observable: `state.open` makes the
  // palette re-read bindings and commands each time it opens.
  const hotkeyHints = useMemo(() => {
    const hints = new Map<string, string>();
    const mac = isMacPlatform();
    for (const [combo, id] of runtime.hotkeys.bindings()) {
      if (!hints.has(id)) hints.set(id, comboLabel(combo, mac));
    }
    return hints;
    // eslint-disable-next-line react-hooks/exhaustive-deps -- `state.open` re-reads the mutable registries each time the palette opens
  }, [runtime, state.open]);
  const entries = useMemo(
    () =>
      filterPalette(
        runtime.commands.list().map(c => ({
          id: c.id,
          title: c.title,
          shortcut: hotkeyHints.get(c.id),
        })),
        state.query
      ),
    // eslint-disable-next-line react-hooks/exhaustive-deps -- `state.open` re-reads the mutable registries each time the palette opens
    [runtime, state.query, state.open, hotkeyHints]
  );
  useEffect(() => {
    if (state.open) input.current?.focus();
  }, [state.open]);
  if (!state.open) return null;
  const close = () => void runtime.palette.update(s => ({...s, open: false}));
  const runAt = (index: number) => {
    const entry = entries[index];
    if (!entry) return;
    close();
    void runtime.commands
      .execute(entry.id)
      .catch(
        (error: unknown) =>
          void runtime.notifier.notify(
            error instanceof Error ? error.message : t('Command failed'),
            'error'
          )
      );
  };
  return (
    <div className="palette-backdrop" onPointerDown={close}>
      <div
        className="palette j-dialog"
        role="dialog"
        aria-modal="true"
        aria-label={t('Command palette')}
        onPointerDown={e => void e.stopPropagation()}
      >
        <input
          ref={input}
          className="j-input palette__input"
          placeholder={t('Type a command, e.g. four charts or trendline')}
          aria-label={t('Search commands')}
          value={state.query}
          onChange={e =>
            void runtime.palette.update(s => ({
              ...s,
              query: e.target.value,
              index: 0,
            }))
          }
          onKeyDown={e => {
            if (e.key === 'Escape') close();
            else if (e.key === 'ArrowDown') {
              runtime.palette.update(s => ({
                ...s,
                index: (s.index + 1) % Math.max(1, entries.length),
              }));
            } else if (e.key === 'ArrowUp') {
              runtime.palette.update(s => ({
                ...s,
                index:
                  (s.index - 1 + entries.length) % Math.max(1, entries.length),
              }));
            } else if (e.key === 'Enter') runAt(state.index);
            else return;
            e.preventDefault();
          }}
        />
        <ul className="palette__list" role="listbox" aria-label={t('Commands')}>
          {entries.map((entry, index) => (
            <li key={entry.id}>
              <button
                type="button"
                role="option"
                aria-selected={index === state.index}
                className="j-menu__item palette__item"
                onPointerEnter={() =>
                  void runtime.palette.update(s => ({...s, index}))
                }
                onClick={() => void runAt(index)}
              >
                <span>{t(entry.title)}</span>
                {entry.shortcut && <kbd>{entry.shortcut}</kbd>}
              </button>
            </li>
          ))}
          {entries.length === 0 && (
            <li className="j-muted palette__empty">
              {t('No command matches “{{query}}”.', {query: state.query})}
            </li>
          )}
        </ul>
      </div>
    </div>
  );
}
