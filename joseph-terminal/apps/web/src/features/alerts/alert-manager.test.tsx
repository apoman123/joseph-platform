/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Tests for the alert manager: creating a built-in alert job
 * through the dialog, pausing, editing and deleting it.
 */

import {screen, waitFor, within} from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import {afterEach, describe, expect, it} from 'vitest';
import {
  renderFeature,
  type RenderedFeature,
} from '../trading/testing/fake-context';
import type {AlertJob} from '@joseph/contracts';
import {
  alertStatus,
  alertTitle,
  catalogCondition,
  jobInput,
} from './alert-manager';
import {ALERTS_FEATURE} from './index';

let rendered: RenderedFeature | null = null;

afterEach(() => {
  rendered?.dispose();
  rendered?.unmount();
  rendered = null;
});

describe('alert manager', () => {
  it('creates, pauses, edits and deletes a built-in alert', async () => {
    rendered = await renderFeature(ALERTS_FEATURE, 'bottom-panel', 'alerts');
    const user = userEvent.setup();
    await user.click(await screen.findByRole('tab', {name: 'Alert manager'}));
    const create = await screen.findByTestId('alert-create');
    await waitFor(() => void expect(create).toBeEnabled());
    expect(screen.getByText('No alerts yet')).toBeInTheDocument();
    await user.click(create);
    const dialog = screen.getByRole('dialog', {name: 'Create alert'});
    expect(within(dialog).getByTestId('alert-symbol')).toHaveValue(
      'mock:perp:BTCUSD'
    );
    await user.selectOptions(
      within(dialog).getByTestId('alert-condition'),
      'builtin:rsi-level@0'
    );
    const overbought = within(dialog).getByLabelText('Overbought');
    await user.clear(overbought);
    await user.type(overbought, '80');
    await user.click(within(dialog).getByTestId('alert-save'));
    const table = await screen.findByRole('table', {name: 'Alert jobs'});
    const row = within(table).getAllByRole('row')[1];
    if (!row) throw new Error('missing alert row');
    expect(row).toHaveTextContent('RSI overbought / oversold');
    expect(row).toHaveTextContent('Active');
    const [job] = await rendered.ctx.clients.scripts.alerts();
    expect(job?.inputs).toEqual({overbought: 80});
    expect(job?.version).toBe(0);
    await user.click(within(row).getByRole('button', {name: 'Pause'}));
    await waitFor(() => void expect(row).toHaveTextContent('Paused'));
    await user.click(within(row).getByRole('button', {name: 'Edit'}));
    const edit = screen.getByRole('dialog', {name: 'Edit alert'});
    expect(within(edit).getByLabelText('Overbought')).toHaveValue(80);
    await user.click(within(edit).getByRole('button', {name: 'Cancel'}));
    await user.click(within(row).getByRole('button', {name: 'Delete'}));
    expect(await screen.findByText('No alerts yet')).toBeInTheDocument();
  });

  it('creates a price alert with a frequency, expiry and message', async () => {
    rendered = await renderFeature(ALERTS_FEATURE, 'bottom-panel', 'alerts');
    const user = userEvent.setup();
    await user.click(await screen.findByRole('tab', {name: 'Alert manager'}));
    const create = await screen.findByTestId('alert-create');
    await waitFor(() => void expect(create).toBeEnabled());
    await user.click(create);
    const dialog = screen.getByRole('dialog', {name: 'Create alert'});
    await user.selectOptions(within(dialog).getByTestId('alert-type'), 'price');
    expect(within(dialog).queryByTestId('alert-condition')).toBeNull();
    await user.selectOptions(
      within(dialog).getByTestId('alert-price-operator'),
      'crossing_up'
    );
    const value = within(dialog).getByTestId('alert-price-value');
    await user.type(value, '12x');
    expect(within(dialog).getByTestId('alert-save')).toBeDisabled();
    await user.clear(value);
    await user.type(value, '65000.50');
    await user.selectOptions(
      within(dialog).getByTestId('alert-frequency'),
      'once_per_bar'
    );
    await user.selectOptions(within(dialog).getByTestId('alert-expiry'), '7');
    await user.type(
      within(dialog).getByTestId('alert-message'),
      'BTC breakout{enter}at {{{{close}}'
    );
    const before = Date.now();
    await user.click(within(dialog).getByTestId('alert-save'));
    const table = await screen.findByRole('table', {name: 'Alert jobs'});
    const row = within(table).getAllByRole('row')[1];
    if (!row) throw new Error('missing alert row');
    expect(row).toHaveTextContent('BTC breakout');
    expect(row).toHaveTextContent('Price crossing up 65000.5');
    expect(row).toHaveTextContent('Once per bar');
    expect(row).toHaveTextContent('Active');
    const [job] = await rendered.ctx.clients.scripts.alerts();
    if (!job) throw new Error('missing job');
    expect(job.condition).toBe('price');
    expect(job.script_id).toBeNull();
    expect(job.price).toEqual({
      operator: 'crossing_up',
      value: '65000.50',
      source: 'close',
    });
    expect(job.frequency).toBe('once_per_bar');
    expect(job.message).toBe('BTC breakout\nat {{close}}');
    expect(job.expires_ms).toBeGreaterThanOrEqual(before + 7 * 86_400_000);
    await user.click(within(row).getByRole('button', {name: 'Pause'}));
    await waitFor(() => void expect(row).toHaveTextContent('Paused'));
    const [paused] = await rendered.ctx.clients.scripts.alerts();
    expect(paused?.frequency).toBe('once_per_bar');
    expect(paused?.message).toBe(job.message);
    expect(paused?.expires_ms).toBe(job.expires_ms);
    await user.click(within(row).getByRole('button', {name: 'Edit'}));
    const edit = screen.getByRole('dialog', {name: 'Edit alert'});
    expect(within(edit).getByTestId('alert-type')).toHaveValue('price');
    expect(within(edit).getByTestId('alert-price-value')).toHaveValue(
      '65000.50'
    );
    expect(within(edit).getByTestId('alert-expiry')).toHaveValue('keep');
  });

  it('titles jobs from their message and shows their state', () => {
    const job: AlertJob = {
      job_id: 'a',
      instrument_id: 'mock:perp:BTCUSD',
      tf: '1m',
      created_at_ms: 1,
      last_processed_ms: 1,
      title: 'Price crossing 100',
      message: '\n  Breakout \nmore',
      enabled: true,
      state: 'active',
    };
    expect(alertTitle(job)).toBe('Breakout');
    expect(alertTitle({...job, message: ''})).toBe('Price crossing 100');
    expect(alertStatus(job)).toBe('Active');
    expect(alertStatus({...job, state: 'triggered'})).toBe('Triggered');
    expect(alertStatus({...job, state: 'expired'})).toBe('Expired');
    expect(alertStatus({...job, enabled: false})).toBe('Paused');
    expect(alertStatus({...job, last_error: 'x'})).toBe('Error');
    expect(
      jobInput({...job, condition: 'price', price: null}, false)
    ).toMatchObject({condition: 'price', script_id: null, enabled: false});
  });

  it('describes catalog alerts as version 0 conditions', () => {
    const condition = catalogCondition({
      script_id: 'builtin:price-cross',
      kind: 'alert',
      origin: 'builtin',
      title: 'Price crossing',
      short_title: 'Cross',
      description: 'Crosses a level',
      category: 'Price',
      inputs: {},
      source_hash: 'x',
      enabled: true,
      overlay: true,
      package: null,
      package_version: null,
      requests: {},
      source_available: true,
    });
    expect(condition).toEqual({
      scriptId: 'builtin:price-cross',
      version: 0,
      title: 'Price crossing',
      description: 'Crosses a level',
      inputs: {},
    });
  });
});
