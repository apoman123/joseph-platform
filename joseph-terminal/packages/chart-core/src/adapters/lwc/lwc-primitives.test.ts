/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Unit tests of the Lightweight Charts adapter's series
 * primitives: the paint view's z-order and media-space delegation, the
 * host primitive's update hook and the price-axis label primitive.
 */

import {describe, expect, it, vi} from 'vitest';
import type {
  IPrimitivePaneRenderer,
  SeriesAttachedParameter,
  Time,
} from 'lightweight-charts';
import {AxisLabelPrimitive, HostPrimitive} from './lwc-primitives';

/** The rendering target a pane view's renderer draws into. */
type DrawTarget = Parameters<IPrimitivePaneRenderer['draw']>[0];

/**
 * Builds attachment parameters carrying only the update hook.
 * @param requestUpdate Repaint hook the primitive stores.
 * @return Attachment parameters.
 */
function attachment(requestUpdate: () => void): SeriesAttachedParameter<Time> {
  return {requestUpdate} as unknown as SeriesAttachedParameter<Time>;
}

/**
 * Builds a canvas rendering target that hands the scope callback a fixed
 * context.
 * @param context Value the paint callback receives.
 * @return Rendering target.
 */
function target(context: CanvasRenderingContext2D): DrawTarget {
  const fake = {
    useMediaCoordinateSpace: (
      callback: (scope: {context: CanvasRenderingContext2D}) => void
    ) => {
      callback({context});
    },
  };
  return fake as unknown as DrawTarget;
}

describe('HostPrimitive', () => {
  it('exposes one top view, or a bottom view under it with paintBehind', () => {
    const alone = new HostPrimitive(() => undefined);
    expect(alone.paneViews()).toHaveLength(1);
    const [aloneView] = alone.paneViews();
    expect(aloneView?.zOrder?.()).toBe('top');
    const stacked = new HostPrimitive(
      () => undefined,
      () => undefined
    );
    expect(stacked.paneViews()).toHaveLength(2);
    const [below, above] = stacked.paneViews();
    expect(below?.zOrder?.()).toBe('bottom');
    expect(above?.zOrder?.()).toBe('top');
  });

  it('paints through the media coordinate space with the layer context', () => {
    const painted: CanvasRenderingContext2D[] = [];
    const primitive = new HostPrimitive(ctx => {
      painted.push(ctx);
    });
    const context: unknown = {};
    const [view] = primitive.paneViews();
    view?.renderer()?.draw(target(context as CanvasRenderingContext2D));
    expect(painted).toEqual([context]);
  });

  it('stores the update hook while attached and drops it on detach', () => {
    const requestUpdate = vi.fn();
    const primitive = new HostPrimitive(() => undefined);
    primitive.attached(attachment(requestUpdate));
    primitive.update();
    expect(requestUpdate).toHaveBeenCalledTimes(1);
    primitive.detached();
    primitive.update();
    expect(requestUpdate).toHaveBeenCalledTimes(1);
  });
});

describe('AxisLabelPrimitive', () => {
  it('shows no axis view while the label is null', () => {
    const primitive = new AxisLabelPrimitive(() => null);
    expect(primitive.priceAxisViews()).toEqual([]);
  });

  it('maps the current label onto the axis view callbacks', () => {
    const primitive = new AxisLabelPrimitive(() => ({
      y: 42,
      text: '00:12',
      color: '#0e1c25',
      textColor: '#e8f1f5',
    }));
    const views = primitive.priceAxisViews();
    expect(views).toHaveLength(1);
    const view = views[0];
    expect(view?.coordinate()).toBe(42);
    expect(view?.text()).toBe('00:12');
    expect(view?.textColor()).toBe('#e8f1f5');
    expect(view?.backColor()).toBe('#0e1c25');
  });

  it('stores the update hook while attached and drops it on detach', () => {
    const requestUpdate = vi.fn();
    const primitive = new AxisLabelPrimitive(() => null);
    primitive.attached(attachment(requestUpdate));
    primitive.update();
    expect(requestUpdate).toHaveBeenCalledTimes(1);
    primitive.detached();
    primitive.update();
    expect(requestUpdate).toHaveBeenCalledTimes(1);
  });
});
