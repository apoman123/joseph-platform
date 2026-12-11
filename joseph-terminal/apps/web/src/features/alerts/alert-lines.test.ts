/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/** @fileoverview Tests for alert lines, their style and move history. */

import type {AlertJob} from '@joseph/contracts';
import {describe, expect, it} from 'vitest';
import {
  ALERT_LAYER_ID,
  AlertMoveHistory,
  DEFAULT_ALERT_LINE_STYLE,
  buildAlertLayer,
  isLineAlert,
  movedInput,
  readLineStyle,
  roundPrice,
} from './alert-lines';

/**
 * Builds a price alert job.
 * @param patch Field overrides.
 * @return Job.
 */
function job(patch: Partial<AlertJob> = {}): AlertJob {
  return {
    job_id: 'job-1',
    condition: 'price',
    script_id: null,
    version: 0,
    price: {operator: 'crossing_up', value: '64000', source: 'close'},
    instrument_id: 'mock:perp:BTCUSD',
    tf: '5m',
    inputs: {},
    subscription_ids: ['sub-1'],
    enabled: true,
    history_bars: 500,
    frequency: 'once_per_bar',
    expires_ms: null,
    message: 'BTC above 64k',
    created_at_ms: 1,
    last_processed_ms: 1,
    title: 'Price crossing up 64000',
    state: 'active',
    ...patch,
  } as AlertJob;
}

describe('alert lines', () => {
  it('draws one draggable tagged line per active or paused price alert', () => {
    const jobs = [
      job(),
      job({job_id: 'paused', enabled: false}),
      job({job_id: 'done', state: 'triggered'}),
      job({job_id: 'other', instrument_id: 'mock:perp:ETHUSD'}),
      job({
        job_id: 'script',
        condition: 'script',
        price: null,
        script_id: 'builtin:rsi-level',
      }),
    ];
    const layer = buildAlertLayer(
      jobs,
      'mock:perp:BTCUSD',
      {...DEFAULT_ALERT_LINE_STYLE, color: '#00ff00', lineWidth: 2},
      true
    );
    expect(layer.layerId).toBe(ALERT_LAYER_ID);
    expect(layer.models).toEqual([
      {
        kind: 'price-line',
        id: 'job-1',
        price: '64000',
        tone: 'warning',
        color: '#00ff00',
        lineStyle: 'dashed',
        lineWidth: 2,
        label: 'Alert: BTC above 64k',
        draggable: true,
        tag: true,
      },
      expect.objectContaining({
        id: 'paused',
        tone: 'muted',
        label: 'Alert: BTC above 64k (paused)',
      }),
    ]);
    expect(isLineAlert(job({price: {operator: 'crossing', value: 'x'}}))).toBe(
      false
    );
  });

  it('hides every line when the style says so, and in replay cannot drag', () => {
    const hidden = buildAlertLayer([job()], 'mock:perp:BTCUSD', {
      ...DEFAULT_ALERT_LINE_STYLE,
      visible: false,
    });
    expect(hidden.visible).toBe(false);
    expect(hidden.models).toEqual([]);
    const replay = buildAlertLayer(
      [job()],
      'mock:perp:BTCUSD',
      DEFAULT_ALERT_LINE_STYLE,
      false
    );
    expect(replay.models[0]).toMatchObject({draggable: false});
  });

  it('reads stored styles defensively', () => {
    expect(readLineStyle(undefined)).toEqual(DEFAULT_ALERT_LINE_STYLE);
    expect(
      readLineStyle({
        visible: false,
        color: '#AbCdEf',
        lineStyle: 'dotted',
        lineWidth: 3,
      })
    ).toEqual({
      visible: false,
      color: '#AbCdEf',
      lineStyle: 'dotted',
      lineWidth: 3,
    });
    expect(
      readLineStyle({color: 'red', lineStyle: 'wavy', lineWidth: 9})
    ).toEqual(DEFAULT_ALERT_LINE_STYLE);
  });

  it('rounds chart prices to the tick as exact decimals', () => {
    expect(roundPrice(64123.456, '0.5')).toBe('64123.5');
    expect(roundPrice(0.000123456, '0.0000001')).toBe('0.0001235');
    expect(roundPrice(100.2, 'bad')).toBe('100.2');
  });

  it('moves an alert by saving only its level', () => {
    expect(movedInput(job(), '65000')).toEqual({
      condition: 'price',
      script_id: null,
      version: 0,
      price: {operator: 'crossing_up', value: '65000', source: 'close'},
      instrument_id: 'mock:perp:BTCUSD',
      tf: '5m',
      inputs: {},
      subscription_ids: ['sub-1'],
      enabled: true,
      history_bars: 500,
      frequency: 'once_per_bar',
      expires_ms: null,
      message: 'BTC above 64k',
    });
    expect(
      movedInput(job({sound: {tone: 'ping'}}), '1').sound
    ).toEqual({tone: 'ping'});
  });
});

describe('AlertMoveHistory', () => {
  it('undoes and redoes moves in order', () => {
    const history = new AlertMoveHistory();
    expect(history.undo()).toBe(null);
    history.record({jobId: 'a', from: '1', to: '2'});
    history.record({jobId: 'a', from: '2', to: '3'});
    expect(history.undo()).toEqual({jobId: 'a', from: '2', to: '3'});
    expect(history.canRedo()).toBe(true);
    expect(history.redo()).toEqual({jobId: 'a', from: '2', to: '3'});
    expect(history.undo()?.to).toBe('3');
    // A new move clears what could be redone.
    history.record({jobId: 'b', from: '5', to: '6'});
    expect(history.canRedo()).toBe(false);
    history.forget('b');
    expect(history.undo()).toEqual({jobId: 'a', from: '1', to: '2'});
    expect(history.canUndo()).toBe(false);
  });

  it('puts back a step that failed to apply', () => {
    const history = new AlertMoveHistory();
    const move = {jobId: 'a', from: '1', to: '2'};
    history.record(move);
    history.restore(history.undo() ?? move, 'undo');
    expect(history.canUndo()).toBe(true);
    expect(history.canRedo()).toBe(false);
    history.undo();
    history.restore(history.redo() ?? move, 'redo');
    expect(history.canRedo()).toBe(true);
  });
});
