/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The alerts feature's always-mounted host (a status-bar
 * item): the mute button, the alert dialog wherever it was asked for (the
 * chart, the top bar, the manager), and the pop-up cards of fired alerts at
 * the top right of the window. A card names the alert, its message, symbol
 * and time; it stays while its sound rings and closes on its own 30 s
 * after that unless the pointer is on it. × stops the sound and closes the
 * card; the bell keeps the card and stops the sound. A notification's
 * Stop button (service worker) stops every sound too.
 */

'use client';
import {formatUtcDateTime} from '@joseph/chart-trading';
import {translate} from '@joseph/i18n';
import {Bell, BellOff, X} from 'lucide-react';
import {useEffect, useRef, useState, type ReactNode} from 'react';
import {createPortal} from 'react-dom';
import {useStore, type WebFeatureContext} from '../../shell/react-bindings';
import {InstrumentLabel} from '../trading/ui/primitives';
import {AlertDialog} from './alert-dialog';
import {alertTitle} from './alert-model';
import type {AlertPopup, AlertsRuntime} from './alerts-runtime';
import styles from './alerts.module.css';

/** Message the service worker posts when a notification's Stop is used. */
export const SW_STOP_MESSAGE = 'joseph-alert-sound-stop';

/** Seconds a silent card stays before it closes on its own. */
const CARD_SECONDS = 30;

/** Props of the host parts. */
export interface AlertHostProps {
  /** Feature context. */
  ctx: WebFeatureContext;
  /** Alerts runtime. */
  runtime: AlertsRuntime;
}

/**
 * Renders the alert dialog while one is requested.
 * @param props Context and runtime.
 * @return Dialog, or null.
 */
export function AlertDialogHost({ctx, runtime}: AlertHostProps): ReactNode {
  const request = useStore(runtime.dialog);
  const conditions = useStore(runtime.conditions);
  const destinations = useStore(runtime.destinations);
  const settings = useStore(runtime.settings);
  const selection = useStore(ctx.selection);
  if (!request) return null;
  const editing = request.mode === 'edit' ? request.job : null;
  return (
    <AlertDialog
      key={editing?.job_id ?? 'new'}
      conditions={conditions}
      destinations={destinations}
      editing={editing}
      prefill={request.mode === 'new' ? request.prefill : null}
      instrumentId={selection.instrumentId ?? 'mock:perp:BTCUSD'}
      timeframe={selection.timeframe ?? '5m'}
      defaultSound={settings.defaults}
      onPreview={spec => void runtime.player.preview(spec)}
      onSave={async body => {
        await runtime.save(body, editing?.job_id);
      }}
      onClose={() => void runtime.dialog.set(null)}
    />
  );
}

/**
 * Renders one pop-up card.
 * @param props Card, whether it rings, and the actions.
 * @return Card element.
 */
function PopupCard({
  popup,
  ringing,
  onClose,
  onMute,
  onOpen,
  onUndo,
}: {
  popup: AlertPopup;
  ringing: boolean;
  onClose: () => void;
  onMute: () => void;
  onOpen: () => void;
  onUndo: () => void;
}): ReactNode {
  const hovered = useRef(false);
  const [quietSince, setQuietSince] = useState(() => Date.now());
  useEffect(() => {
    if (ringing) return;
    setQuietSince(Date.now());
  }, [ringing]);
  useEffect(() => {
    if (ringing || popup.signal === null) return;
    const timer = setInterval(() => {
      if (!hovered.current && Date.now() - quietSince >= CARD_SECONDS * 1000) {
        onClose();
      }
    }, 1000);
    return () => void clearInterval(timer);
  }, [ringing, quietSince, onClose, popup.signal]);
  const signal = popup.signal;
  if (!signal) {
    return (
      <div
        className={styles.popup}
        role="group"
        aria-label={translate('Alert moved', 'features-other')}
        data-testid="alert-move-notice"
      >
        <div className={styles.popupBody}>
          <p className={styles.popupMessage}>{popup.text}</p>
        </div>
        <div className={styles.popupActions}>
          <button
            type="button"
            className="j-btn j-btn--sm"
            data-testid="alert-move-undo"
            onClick={onUndo}
          >
            {translate('Undo', 'features-other')}
          </button>
          <button
            type="button"
            className="j-btn j-btn--ghost j-btn--icon j-btn--sm"
            aria-label={translate('Close', 'features-other')}
            onClick={onClose}
          >
            <X size={14} aria-hidden="true" />
          </button>
        </div>
      </div>
    );
  }
  const title = popup.job
    ? alertTitle(popup.job)
    : (signal.condition ?? translate('Alert', 'features-other'));
  return (
    <div
      className={styles.popup}
      role="group"
      aria-label={translate('Alert: {{title}}', 'features-other', {title})}
      data-testid="alert-popup"
      data-ringing={ringing}
      onPointerEnter={() => void (hovered.current = true)}
      onPointerLeave={() => void (hovered.current = false)}
    >
      <button
        type="button"
        className={styles.popupBody}
        title={translate('Show on the chart', 'features-other')}
        onClick={onOpen}
      >
        <strong className={styles.popupTitle}>{title}</strong>
        <span className={styles.popupMessage}>{signal.message}</span>
        <span className={styles.popupMeta}>
          <InstrumentLabel instrumentId={signal.instrument_id} />
          <span className="j-tabular">
            {formatUtcDateTime(signal.evaluated_at_ms)}
          </span>
        </span>
      </button>
      <div className={styles.popupActions}>
        {ringing && (
          <button
            type="button"
            className="j-btn j-btn--ghost j-btn--icon j-btn--sm"
            aria-label={translate('Stop sound', 'features-other')}
            title={translate(
              'Stop the sound and keep this card',
              'features-other'
            )}
            data-testid="alert-popup-mute"
            onClick={onMute}
          >
            <BellOff size={14} aria-hidden="true" />
          </button>
        )}
        <button
          type="button"
          className="j-btn j-btn--ghost j-btn--icon j-btn--sm"
          aria-label={translate('Close alert', 'features-other')}
          title={translate('Stop the sound and close', 'features-other')}
          data-testid="alert-popup-close"
          onClick={onClose}
        >
          <X size={14} aria-hidden="true" />
        </button>
      </div>
    </div>
  );
}

/**
 * Renders the pop-up cards at the top right of the window.
 * @param props Context and runtime.
 * @return Stack element.
 */
export function AlertPopups({ctx, runtime}: AlertHostProps): ReactNode {
  const popups = useStore(runtime.popups);
  const [, setRevision] = useState(0);
  useEffect(
    () => runtime.player.subscribe(() => void setRevision(n => n + 1)),
    [runtime]
  );
  return (
    <div
      className={styles.popups}
      role="region"
      aria-label={translate('Fired alerts', 'features-other')}
      aria-live="assertive"
    >
      {popups.map(popup => (
        <PopupCard
          key={popup.key}
          popup={popup}
          ringing={runtime.player.isRinging(popup.key)}
          onClose={() => void runtime.dismiss(popup.key)}
          onMute={() => void runtime.player.stop(popup.key)}
          onUndo={() => {
            runtime.dismiss(popup.key);
            void runtime.undo();
          }}
          onOpen={() => {
            const signal = popup.signal;
            if (!signal) return;
            runtime.player.stop(popup.key);
            ctx.events.emit('signal.focus', {
              instrumentId: signal.instrument_id,
              timeframe: signal.timeframe,
              timeMs: signal.bar_start_ms,
            });
          }}
        />
      ))}
    </div>
  );
}

/**
 * The status-bar host: a mute button, and (in portals) the pop-ups and the
 * alert dialog. While mounted it claims the dialog from the manager.
 * @param props Context and runtime.
 * @return Status-bar item.
 */
export function AlertsHost({ctx, runtime}: AlertHostProps): ReactNode {
  const muted = useStore(runtime.muted);
  useEffect(() => {
    runtime.hosts.update(n => n + 1);
    // Browsers start audio suspended until a user gesture.
    const unlock = () => void runtime.player.unlock();
    window.addEventListener('pointerdown', unlock, {once: true});
    const container =
      typeof navigator !== 'undefined' ? navigator.serviceWorker : undefined;
    const onMessage = (event: MessageEvent) => {
      if ((event.data as {type?: unknown} | null)?.type === SW_STOP_MESSAGE) {
        runtime.player.stopAll();
      }
    };
    container?.addEventListener('message', onMessage);
    return () => {
      runtime.hosts.update(n => n - 1);
      window.removeEventListener('pointerdown', unlock);
      container?.removeEventListener('message', onMessage);
    };
  }, [runtime]);
  return (
    <>
      <button
        type="button"
        className={`statusbar__item ${styles.mute}`}
        aria-pressed={muted}
        aria-label={
          muted
            ? translate('Unmute alert sounds', 'features-other')
            : translate('Mute alert sounds', 'features-other')
        }
        title={
          muted
            ? translate('Alert sounds are muted', 'features-other')
            : translate('Mute alert sounds', 'features-other')
        }
        data-testid="alert-sound-mute"
        onClick={() => void runtime.player.setMuted(!muted)}
      >
        {muted ? (
          <BellOff size={12} aria-hidden="true" />
        ) : (
          <Bell size={12} aria-hidden="true" />
        )}
      </button>
      {typeof document !== 'undefined' &&
        createPortal(
          <>
            <AlertPopups ctx={ctx} runtime={runtime} />
            <AlertDialogHost ctx={ctx} runtime={runtime} />
          </>,
          document.body
        )}
    </>
  );
}
