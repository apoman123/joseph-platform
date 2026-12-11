/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/** @fileoverview Tests for the DOM price tags of price lines. */

import {afterEach, describe, expect, it, vi} from 'vitest';
import type {OverlayLayer} from './overlay-model';
import {
  PriceTagLayer,
  contrastText,
  hasTag,
  tagHit,
  tagSpecs,
} from './price-tags';

const LAYER: OverlayLayer = {
  layerId: 'orders',
  zIndex: 1,
  visible: true,
  models: [
    {
      kind: 'price-line',
      id: 'plain',
      price: '100',
      tone: 'bid',
      lineStyle: 'solid',
      label: 'No tag',
    },
    {
      kind: 'price-line',
      id: 'tagged',
      price: '110',
      tone: 'bid',
      color: '#ffffff',
      lineStyle: 'solid',
      label: 'Buy 1',
      draggable: true,
      actions: [{id: 'cancel', glyph: '×', title: 'Cancel order'}],
    },
    {
      kind: 'price-line',
      id: 'ray',
      price: '120',
      tone: 'bid',
      lineStyle: 'solid',
      label: 'Ray',
      tag: true,
      fromMs: 5,
    },
  ],
};

afterEach(() => {
  document.body.replaceChildren();
});

describe('price tags', () => {
  it('tags full-width lines with `tag` or buttons only', () => {
    expect(hasTag({tag: true})).toBe(true);
    expect(hasTag({actions: [{id: 'a', glyph: 'x', title: 'X'}]})).toBe(true);
    expect(hasTag({actions: []})).toBe(false);
    expect(hasTag({tag: true, fromMs: 1})).toBe(false);
  });

  it('lists tags with their y, and a dragged line at its drag price', () => {
    const specs = tagSpecs(
      [LAYER],
      price => 1000 - price,
      () => '#123456'
    );
    expect(specs.map(s => [s.modelId, s.y, s.draggable])).toEqual([
      ['tagged', 890, true],
    ]);
    const dragged = tagSpecs(
      [LAYER],
      price => 1000 - price,
      () => '#000',
      {
        key: 'orders\u0000tagged',
        price: 150,
      }
    );
    expect(dragged[0]?.y).toBe(850);
    expect(
      tagSpecs(
        [{...LAYER, visible: false}],
        () => 0,
        () => '#000'
      )
    ).toEqual([]);
  });

  it('picks readable text for the tag colour', () => {
    expect(contrastText('#ffffff')).toBe('#000');
    expect(contrastText('#fff')).toBe('#000');
    expect(contrastText('#102030')).toBe('#fff');
    expect(contrastText('rgb(0,0,0)')).toBe('#fff');
  });

  it('renders tags at their lines and reports button presses', () => {
    const container = document.createElement('div');
    document.body.append(container);
    const onAction = vi.fn();
    const layer = new PriceTagLayer(container, onAction);
    const plot = {left: 0, width: 400, height: 300};
    const specs = tagSpecs(
      [LAYER],
      () => 50,
      () => '#ffffff'
    );
    layer.sync(specs, plot, 'sans-serif');
    const tag = container.querySelector<HTMLElement>(
      '[data-testid="chart-price-tag"]'
    );
    expect(tag?.textContent).toBe('Buy 1×');
    expect(tag?.style.top).toBe('42px');
    expect(tag?.style.display).toBe('flex');
    const button = tag?.querySelector('button');
    expect(button?.getAttribute('aria-label')).toBe('Cancel order');
    button?.click();
    expect(onAction).toHaveBeenCalledWith('orders', 'tagged', 'cancel');
    expect(tagHit(button ?? null)).toEqual({
      key: 'orders\u0000tagged',
      actionId: 'cancel',
    });
    expect(tagHit(tag?.firstElementChild ?? null)).toEqual({
      key: 'orders\u0000tagged',
      actionId: null,
    });
    expect(tagHit(container)).toBe(null);
    // Off the price pane the tag hides; without its line it goes away.
    layer.sync(
      specs.map(s => ({...s, y: 400})),
      plot,
      'sans-serif'
    );
    expect(tag?.style.display).toBe('none');
    layer.sync([], plot, 'sans-serif');
    expect(container.querySelector('[data-testid="chart-price-tag"]')).toBe(
      null
    );
    layer.destroy();
    expect(container.children).toHaveLength(0);
  });
});
