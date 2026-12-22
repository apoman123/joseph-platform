/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Price alerts on the chart: one line per active or paused
 * price alert of the chart's symbol, in the user's alert line style, whose
 * axis label is the alert's tag on the price scale and whose DOM tag names
 * it. Dragging a line moves its alert (a saved edit of the job's price),
 * and the moves can be undone and redone.
 */

import type {
  OverlayLayer,
  OverlayLineStyle,
  OverlayLineWidth,
  PriceLineOverlay,
} from '@joseph/chart-core';
import {Decimal, type AlertJob, type AlertJobInput} from '@joseph/contracts';
import {translate} from '@joseph/i18n';
import {alertTitle, jobInput} from './alert-model';

/** Layer id of the alert lines. */
export const ALERT_LAYER_ID = 'alerts:price';

/** Look of the alert lines (Settings → Notifications, or chart settings). */
export interface AlertLineStyle {
  /** Whether alert lines and their tags are shown. */
  visible: boolean;
  /** Line colour `#rrggbb`, or null for the theme's warning colour. */
  color: string | null;
  /** Dash style. */
  lineStyle: OverlayLineStyle;
  /** Width in CSS pixels. */
  lineWidth: OverlayLineWidth;
}

/** Default look: dashed, 1 px, the theme's warning colour. */
export const DEFAULT_ALERT_LINE_STYLE: AlertLineStyle = {
  visible: true,
  color: null,
  lineStyle: 'dashed',
  lineWidth: 1,
};

/**
 * Reads a stored line style defensively.
 * @param stored Any stored value.
 * @return Style; invalid fields take their defaults.
 */
export function readLineStyle(stored: unknown): AlertLineStyle {
  const value = (stored ?? {}) as Partial<
    Record<keyof AlertLineStyle, unknown>
  >;
  const style = value.lineStyle;
  const width = value.lineWidth;
  return {
    visible:
      typeof value.visible === 'boolean'
        ? value.visible
        : DEFAULT_ALERT_LINE_STYLE.visible,
    color:
      typeof value.color === 'string' && /^#[0-9a-f]{6}$/i.test(value.color)
        ? value.color
        : null,
    lineStyle:
      style === 'solid' || style === 'dashed' || style === 'dotted'
        ? style
        : DEFAULT_ALERT_LINE_STYLE.lineStyle,
    lineWidth:
      width === 1 || width === 2 || width === 3 || width === 4
        ? width
        : DEFAULT_ALERT_LINE_STYLE.lineWidth,
  };
}

/**
 * Returns whether a job is drawn as a line: a price alert that is active
 * or paused (triggered and expired alerts are not).
 * @param job Alert job.
 * @return True for drawable price alerts.
 */
export function isLineAlert(job: AlertJob): boolean {
  return (
    job.condition === 'price' &&
    job.price != null &&
    (job.state ?? 'active') === 'active' &&
    Decimal.isValid(job.price.value)
  );
}

/**
 * Builds the alert-lines layer of one chart.
 * @param jobs Alert jobs (any symbol).
 * @param instrumentId Chart symbol.
 * @param style Line style.
 * @param draggable Whether the lines can be moved (not in replay).
 * @return Layer with one draggable, tagged line per price alert; empty
 *     (and hidden) when the style hides alert lines.
 */
export function buildAlertLayer(
  jobs: readonly AlertJob[],
  instrumentId: string,
  style: AlertLineStyle,
  draggable = true
): OverlayLayer {
  const models: PriceLineOverlay[] = [];
  if (style.visible) {
    for (const job of jobs) {
      if (job.instrument_id !== instrumentId || !isLineAlert(job)) continue;
      const paused = !job.enabled;
      models.push({
        kind: 'price-line',
        id: job.job_id,
        price: Decimal.parse(job.price?.value ?? '0').toString(),
        tone: paused ? 'muted' : 'warning',
        ...(style.color && !paused ? {color: style.color} : {}),
        lineStyle: style.lineStyle,
        lineWidth: style.lineWidth,
        label: paused
          ? translate('Alert: {{title}} (paused)', 'features-other', {
              title: alertTitle(job),
            })
          : translate('Alert: {{title}}', 'features-other', {
              title: alertTitle(job),
            }),
        draggable,
        tag: true,
      });
    }
  }
  return {
    layerId: ALERT_LAYER_ID,
    zIndex: 30,
    visible: style.visible,
    models,
  };
}

/**
 * Rounds a chart price to the instrument's tick.
 * @param price Display price from the chart.
 * @param tickSize Tick size (decimal string).
 * @return Exact decimal string.
 */
export function roundPrice(price: number, tickSize: string): string {
  const tick = Decimal.isValid(tickSize) ? Decimal.parse(tickSize) : null;
  const exact = Decimal.fromNumber(price, 10);
  return (tick && !tick.isZero() ? exact.roundToStep(tick) : exact)
    .normalize()
    .toString();
}

/**
 * Builds the save request that moves a price alert to a new level.
 * @param job Price alert.
 * @param value New level (decimal string).
 * @return Request keeping every other field; saving re-arms the job.
 */
export function movedInput(job: AlertJob, value: string): AlertJobInput {
  const input = jobInput(job, job.enabled ?? false);
  return {
    ...input,
    price: {
      source: 'close',
      ...job.price,
      operator: job.price?.operator ?? 'crossing',
      value,
    },
  };
}

/** One move of an alert line. */
export interface AlertMove {
  /** Job moved. */
  jobId: string;
  /** Level before. */
  from: string;
  /** Level after. */
  to: string;
}

/** Undo and redo stacks of alert moves (newest last), at most 50 each. */
export class AlertMoveHistory {
  private readonly done: AlertMove[] = [];
  private readonly undone: AlertMove[] = [];

  /**
   * Records a move; it clears the redo stack.
   * @param move Move.
   */
  record(move: AlertMove): void {
    this.done.push(move);
    if (this.done.length > 50) this.done.shift();
    this.undone.splice(0);
  }

  /**
   * Takes the move to undo.
   * @return The newest move (its `from` is the level to restore), or null.
   */
  undo(): AlertMove | null {
    const move = this.done.pop() ?? null;
    if (move) this.undone.push(move);
    return move;
  }

  /**
   * Takes the move to redo.
   * @return The newest undone move (its `to` is the level to restore), or
   *     null.
   */
  redo(): AlertMove | null {
    const move = this.undone.pop() ?? null;
    if (move) this.done.push(move);
    return move;
  }

  /**
   * Puts back a move whose undo or redo failed.
   * @param move Move.
   * @param direction Which operation failed.
   */
  restore(move: AlertMove, direction: 'undo' | 'redo'): void {
    if (direction === 'undo') {
      this.undone.pop();
      this.done.push(move);
    } else {
      this.done.pop();
      this.undone.push(move);
    }
  }

  /**
   * Drops the moves of a deleted job.
   * @param jobId Job id.
   */
  forget(jobId: string): void {
    for (const stack of [this.done, this.undone]) {
      for (let i = stack.length - 1; i >= 0; i--) {
        if (stack[i]?.jobId === jobId) stack.splice(i, 1);
      }
    }
  }

  /**
   * Returns whether there is a move to undo.
   * @return True when `undo` would return a move.
   */
  canUndo(): boolean {
    return this.done.length > 0;
  }

  /**
   * Returns whether there is a move to redo.
   * @return True when `redo` would return a move.
   */
  canRedo(): boolean {
    return this.undone.length > 0;
  }
}
