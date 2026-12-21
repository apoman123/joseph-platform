/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The script editor's form fields: the identity fields
 * (script id, name, kind, overlay), the JSON settings fields (default
 * inputs, library pins, other timeframes and symbols) and the strategy
 * simulation fields, rendered as plain controlled components.
 */

import {type ScriptVersion} from '@joseph/contracts';
import {fireEvent, render, screen} from '@testing-library/react';
import {describe, expect, it, vi} from 'vitest';
import {
  ScriptIdentityFields,
  ScriptSettingsFields,
  ScriptStrategyFields,
  type ScriptIdentityFieldsProps,
  type ScriptSettingsFieldsProps,
  type ScriptStrategyFieldsProps,
} from './python-editor-fields';

/**
 * Builds a saved or declared version for the field props.
 * @param overrides Fields replacing the defaults.
 * @return Script version.
 */
function scriptVersion(overrides: Partial<ScriptVersion> = {}): ScriptVersion {
  return {
    script_id: 'my-script',
    kind: 'indicator',
    name: 'My script',
    source: '# script',
    source_hash: 'hash-1',
    version: 1,
    created_at_ms: 0,
    ...overrides,
  };
}

/**
 * Builds the identity fields props over plain-script defaults.
 * @param overrides Props replacing the defaults.
 * @return Identity props with a fresh update spy.
 */
function identityProps(
  overrides: Partial<ScriptIdentityFieldsProps> = {}
): ScriptIdentityFieldsProps {
  return {
    declared: null,
    kind: 'indicator',
    name: 'My indicator',
    overlay: false,
    pine: false,
    rust: false,
    saved: null,
    slug: 'my-indicator',
    update: vi.fn(),
    ...overrides,
  };
}

/**
 * Builds the JSON settings fields props over python-tab defaults.
 * @param overrides Props replacing the defaults.
 * @return Settings props with a fresh update spy.
 */
function settingsProps(
  overrides: Partial<ScriptSettingsFieldsProps> = {}
): ScriptSettingsFieldsProps {
  return {
    declared: null,
    defaults: '{"length": 20}',
    libraries: '{}',
    pine: false,
    requests: '{}',
    rust: false,
    update: vi.fn(),
    ...overrides,
  };
}

/**
 * Builds the strategy simulation fields props with fresh setter spies.
 * @param overrides Props replacing the defaults.
 * @return Strategy props.
 */
function strategyProps(
  overrides: Partial<ScriptStrategyFieldsProps> = {}
): ScriptStrategyFieldsProps {
  return {
    commission: 5,
    equity: 10_000,
    setCommission: vi.fn(),
    setEquity: vi.fn(),
    setSlippage: vi.fn(),
    slippage: 2,
    ...overrides,
  };
}

describe('script identity fields', () => {
  it('edits the slug, name and overlay of a plain script', () => {
    const update = vi.fn();
    render(<ScriptIdentityFields {...identityProps({update})} />);
    const slug = screen.getByLabelText('Script ID');
    expect(slug).toBeEnabled();
    fireEvent.change(slug, {target: {value: 'renamed-script'}});
    expect(update).toHaveBeenCalledWith({slug: 'renamed-script'});
    const name = screen.getByLabelText('Name');
    expect(name).not.toHaveAttribute('readonly');
    expect(name).not.toHaveAttribute('title');
    fireEvent.change(name, {target: {value: 'Renamed'}});
    expect(update).toHaveBeenCalledWith({name: 'Renamed'});
    fireEvent.click(screen.getByLabelText('Overlay price chart'));
    expect(update).toHaveBeenCalledWith({overlay: true});
  });

  it('shows the role and locks it', () => {
    render(<ScriptIdentityFields {...identityProps()} />);
    const kind = screen.getByLabelText('Kind');
    expect(kind).toHaveAttribute('readonly');
    expect(kind).toHaveValue('indicator');
  });

  it('locks the slug of a saved script', () => {
    render(
      <ScriptIdentityFields {...identityProps({saved: scriptVersion()})} />
    );
    expect(screen.getByLabelText('Script ID')).toBeDisabled();
  });

  it('reads name and overlay from a declared version', () => {
    render(
      <ScriptIdentityFields
        {...identityProps({declared: scriptVersion({declared: true})})}
      />
    );
    expect(screen.getByLabelText('Name')).toHaveAttribute('readonly');
    expect(screen.getByLabelText('Overlay price chart')).toBeDisabled();
  });

  it('reads the pine declaration title and role', () => {
    render(
      <ScriptIdentityFields
        {...identityProps({kind: 'strategy', pine: true})}
      />
    );
    const name = screen.getByLabelText('Name');
    expect(name).toHaveAttribute('readonly');
    expect(name).toHaveAttribute(
      'title',
      'The declaration statement\u2019s title'
    );
    expect(screen.getByLabelText('Kind')).toHaveValue('Pine strategy');
    expect(screen.getByLabelText('Overlay price chart')).toBeDisabled();
  });

  it('reads the rust module declaration title and role', () => {
    render(
      <ScriptIdentityFields
        {...identityProps({kind: 'indicator', rust: true})}
      />
    );
    const name = screen.getByLabelText('Name');
    expect(name).toHaveAttribute('readonly');
    expect(name).toHaveAttribute(
      'title',
      'The module declaration\u2019s title'
    );
    expect(screen.getByLabelText('Kind')).toHaveValue('Rust indicator');
    expect(screen.getByLabelText('Overlay price chart')).toBeDisabled();
  });
});

describe('script settings fields', () => {
  it('edits the JSON settings of a python script', () => {
    const update = vi.fn();
    render(<ScriptSettingsFields {...settingsProps({update})} />);
    const defaults = screen.getByLabelText('Default inputs (JSON)');
    expect(defaults).toHaveValue('{"length": 20}');
    fireEvent.change(defaults, {target: {value: '{"length": 5}'}});
    expect(update).toHaveBeenCalledWith({defaults: '{"length": 5}'});
    const libraries = screen.getByLabelText('Pinned libraries (JSON)');
    expect(libraries).toHaveAttribute(
      'placeholder',
      '{"math": {"script_id": "math-tools", "version": 1}}'
    );
    fireEvent.change(libraries, {target: {value: '{"math": {}}'}});
    expect(update).toHaveBeenCalledWith({libraries: '{"math": {}}'});
    const requests = screen.getByLabelText('Other timeframes / symbols (JSON)');
    expect(requests).toHaveAttribute(
      'placeholder',
      '{"daily": {"tf": "1d", "limit": 500}}'
    );
    fireEvent.change(requests, {target: {value: '{"daily": {}}'}});
    expect(update).toHaveBeenCalledWith({requests: '{"daily": {}}'});
  });

  it('hides the input-only settings of a pine script', () => {
    const update = vi.fn();
    render(<ScriptSettingsFields {...settingsProps({pine: true, update})} />);
    expect(screen.queryByLabelText('Default inputs (JSON)')).toBeNull();
    expect(
      screen.queryByLabelText('Other timeframes / symbols (JSON)')
    ).toBeNull();
    const pins = screen.getByLabelText('Library pins by import path (JSON)');
    expect(pins).toHaveAttribute(
      'placeholder',
      '{"me/BandMath/2": {"script_id": "band-math", "version": 2}}'
    );
    fireEvent.change(pins, {target: {value: '{"me/BandMath/2": {}}'}});
    expect(update).toHaveBeenCalledWith({
      libraries: '{"me/BandMath/2": {}}',
    });
  });

  it('keeps the defaults of a rust script and hides pins and requests', () => {
    const update = vi.fn();
    render(<ScriptSettingsFields {...settingsProps({rust: true, update})} />);
    const defaults = screen.getByLabelText('Default inputs (JSON)');
    expect(defaults).toHaveValue('{"length": 20}');
    expect(screen.queryByLabelText('Pinned libraries (JSON)')).toBeNull();
    expect(
      screen.queryByLabelText('Library pins by import path (JSON)')
    ).toBeNull();
    expect(
      screen.queryByLabelText('Other timeframes / symbols (JSON)')
    ).toBeNull();
    fireEvent.change(defaults, {target: {value: '{"length": 5}'}});
    expect(update).toHaveBeenCalledWith({defaults: '{"length": 5}'});
  });

  it('locks the declared settings but keeps pins editable', () => {
    render(
      <ScriptSettingsFields
        {...settingsProps({declared: scriptVersion({declared: true})})}
      />
    );
    expect(screen.getByLabelText('Default inputs (JSON)')).toHaveAttribute(
      'readonly'
    );
    expect(
      screen.getByLabelText('Other timeframes / symbols (JSON)')
    ).toHaveAttribute('readonly');
    expect(
      screen.getByLabelText('Pinned libraries (JSON)')
    ).not.toHaveAttribute('readonly');
  });
});

describe('script strategy fields', () => {
  it('edits the simulation numbers', () => {
    const setCommission = vi.fn();
    const setEquity = vi.fn();
    const setSlippage = vi.fn();
    render(
      <ScriptStrategyFields
        {...strategyProps({setCommission, setEquity, setSlippage})}
      />
    );
    const equity = screen.getByLabelText('Initial equity');
    expect(equity).toHaveValue(10_000);
    expect(equity).toHaveAttribute('min', '1');
    fireEvent.change(equity, {target: {value: '25000'}});
    expect(setEquity).toHaveBeenCalledWith(25_000);
    const commission = screen.getByLabelText('Commission (bps)');
    expect(commission).toHaveValue(5);
    expect(commission).toHaveAttribute('min', '0');
    fireEvent.change(commission, {target: {value: '10'}});
    expect(setCommission).toHaveBeenCalledWith(10);
    const slippage = screen.getByLabelText('Slippage (bps)');
    expect(slippage).toHaveValue(2);
    expect(slippage).toHaveAttribute('min', '0');
    fireEvent.change(slippage, {target: {value: '1'}});
    expect(setSlippage).toHaveBeenCalledWith(1);
  });
});
