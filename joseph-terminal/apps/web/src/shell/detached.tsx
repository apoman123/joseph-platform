/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Main-window UI of detachable panes: the button that opens a
 * pane in another window, the placeholder left in its slot (focus or bring
 * back the window) and the banner that offers "Restore pop-outs" when the
 * windows are gone (after a browser restart; browsers only open windows
 * from a click). After a reload of this window, pop-outs that kept running
 * reconnect on their own, so the banner waits for the short probe first.
 */

'use client';
import {
  dormantPanes,
  paneKey,
  paneStatus,
  type DetachedPane,
  type DetachedPaneRef,
  type DetachedStatus,
} from '@joseph/terminal-shell';
import {AppWindow, ExternalLink} from 'lucide-react';
import type {ReactElement} from 'react';
import {useTranslation} from 'react-i18next';
import {useStore} from './react-bindings';
import {useRuntime} from './runtime-context';

/** Status lines shown in placeholders. */
const STATUS_TEXT: Readonly<Record<DetachedStatus, string>> = {
  opening: 'Opening the window…',
  live: 'Linked: follows link groups, theme and workspace changes.',
  reconnecting: 'Reconnecting to the window that kept running…',
  dormant: 'This pane was in another window that is no longer open.',
  lost: 'The window stopped responding.',
};

/**
 * Returns the detached pane for a reference, with its current status.
 * @param ref Pane reference.
 * @return Pane and status, or null when docked.
 */
export function useDetached(
  ref: DetachedPaneRef
): {pane: DetachedPane; status: DetachedStatus} | null {
  const runtime = useRuntime();
  const state = useStore(runtime.detached);
  const key = paneKey(ref);
  const pane = state.panes.find(p => p.key === key);
  if (!pane) return null;
  return {pane, status: paneStatus(state, key, Date.now())};
}

/**
 * Renders the icon button that opens a pane in another window. Its
 * `aria-label` names the pane.
 * @param props Pane, title and test id.
 * @return Button, or null when windows can't be linked.
 */
export function PopOutButton({
  pane,
  title,
  testId,
}: {
  pane: DetachedPaneRef;
  title: string;
  testId: string;
}): ReactElement | null {
  const runtime = useRuntime();
  const {t} = useTranslation('shell');
  const windows = useStore(runtime.windows);
  if (!windows?.supported) return null;
  return (
    <button
      type="button"
      className="j-btn j-btn--ghost j-btn--icon j-btn--sm pane__popout"
      aria-label={t('Open {{title}} in another window', {title})}
      title={t('Open in another window')}
      data-testid={testId}
      onClick={() => void windows.detach(pane, title)}
    >
      <ExternalLink size={14} aria-hidden="true" />
    </button>
  );
}

/**
 * Renders the placeholder shown where a detached pane used to be: a
 * labelled region, `aria-busy` while its window opens or reconnects, with
 * the status in a `role="status"` line and the window actions as buttons.
 * @param props Pane, status and size variant.
 * @return Placeholder.
 */
export function DetachedPlaceholder({
  pane,
  status,
  compact = false,
}: {
  pane: DetachedPane;
  status: DetachedStatus;
  compact?: boolean;
}): ReactElement {
  const runtime = useRuntime();
  const {t} = useTranslation('shell');
  const windows = useStore(runtime.windows);
  const waiting = status === 'dormant' || status === 'lost';
  return (
    <section
      className={`detached ${compact ? 'detached--compact' : ''}`}
      data-status={status}
      data-testid={`detached-${pane.key}`}
      aria-label={t('{{title}} is in another window', {title: pane.title})}
      aria-busy={status === 'reconnecting' || status === 'opening'}
    >
      <div className="detached__card">
        <span className="detached__glyph" aria-hidden="true">
          <AppWindow size={compact ? 18 : 22} strokeWidth={1.5} />
        </span>
        <div className="detached__text">
          <h2 className="detached__title">{t('Open in another window')}</h2>
          <p className="detached__pane">{pane.title}</p>
          <p className="detached__status" role="status">
            <span className="detached__dot" aria-hidden="true" />
            {t(STATUS_TEXT[status])}
          </p>
        </div>
        <div className="detached__actions">
          {waiting ? (
            <button
              type="button"
              className="j-btn j-btn--sm j-btn--primary"
              data-testid="detached-reopen"
              onClick={() => windows?.reopen(pane.key)}
            >
              {t('Re-open window')}
            </button>
          ) : (
            status !== 'reconnecting' && (
              <button
                type="button"
                className="j-btn j-btn--sm"
                data-testid="detached-focus"
                onClick={() => windows?.focus(pane.key)}
              >
                {t('Focus window')}
              </button>
            )
          )}
          <button
            type="button"
            className="j-btn j-btn--sm j-btn--ghost"
            data-testid="detached-bring-back"
            onClick={() => windows?.redock(pane.key)}
          >
            {t('Bring back')}
          </button>
        </div>
      </div>
    </section>
  );
}

/**
 * Renders the banner offering to restore windows remembered from the saved
 * layout (a browser restart closed them). Hidden while a reloaded main
 * window waits for windows that kept running.
 * @return Banner region, or null when every detached pane has a window.
 */
export function DetachedBanner(): ReactElement | null {
  const runtime = useRuntime();
  const {t} = useTranslation('shell');
  const state = useStore(runtime.detached);
  const dormant = dormantPanes(state, Date.now());
  const windows = useStore(runtime.windows);
  if (dormant.length === 0 || !windows) return null;
  const names = dormant.map(p => p.title).join(', ');
  return (
    <div
      className="detached-banner"
      role="region"
      aria-label={t('Detached windows')}
      data-testid="detached-banner"
    >
      <AppWindow size={15} aria-hidden="true" />
      <p className="detached-banner__text">
        {dormant.length === 1
          ? t('{{name}} was open in another window.', {name: names})
          : t('{{count}} panes were open in other windows: {{names}}.', {
              count: dormant.length,
              names,
            })}
        {dormant.length > 1 && (
          <span className="detached-banner__hint">
            {' '}
            {t(
              'Browsers open one window per click unless pop-ups are allowed for this site.'
            )}
          </span>
        )}
      </p>
      <button
        type="button"
        className="j-btn j-btn--sm j-btn--primary"
        data-testid="reopen-detached"
        title={t(
          'Open the remembered windows again (allow pop-ups for this site to restore all with one click)'
        )}
        onClick={() => void windows.reopenAll()}
      >
        {t('Restore pop-outs')}
      </button>
      <button
        type="button"
        className="j-btn j-btn--sm j-btn--ghost"
        onClick={() => {
          for (const pane of dormant) {
            windows.redock(pane.key);
          }
        }}
      >
        {t('Keep here')}
      </button>
    </div>
  );
}
