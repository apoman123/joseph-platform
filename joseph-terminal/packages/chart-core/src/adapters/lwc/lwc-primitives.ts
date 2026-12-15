/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Series primitives of the Lightweight Charts adapter: the
 * paint view that delegates canvas drawing, the host primitive that
 * carries overlay boxes and custom canvas layers, and the price-axis
 * label primitive behind the bar-close countdown.
 */

import type {
  IPrimitivePaneRenderer,
  IPrimitivePaneView,
  ISeriesPrimitive,
  ISeriesPrimitiveAxisView,
  SeriesAttachedParameter,
  Time,
} from 'lightweight-charts';

/** Pane view that delegates painting to the port. */
class PaintView implements IPrimitivePaneView {
  /**
   * Creates the view.
   * @param paint Paint callback in CSS pixels.
   * @param order Whether the view paints above or below the series.
   */
  constructor(
    private readonly paint: (ctx: CanvasRenderingContext2D) => void,
    private readonly order: 'top' | 'bottom' = 'top'
  ) {}

  /**
   * Returns the z-order: above every series in the pane, or below them for
   * background layers.
   * @return Z order.
   */
  zOrder(): 'top' | 'bottom' {
    return this.order;
  }

  /**
   * Returns a renderer that calls the paint callback.
   * @return Renderer.
   */
  renderer(): IPrimitivePaneRenderer {
    return {
      draw: target => {
        // Media space is CSS pixels with the device pixel ratio already
        // applied, which is what `CanvasLayer.draw` promises its layers.
        target.useMediaCoordinateSpace(({context}) => {
          this.paint(context);
        });
      },
    };
  }
}

/** Series primitive hosting overlay boxes and custom canvas layers. */
export class HostPrimitive implements ISeriesPrimitive<Time> {
  private requestUpdate: (() => void) | null = null;
  private readonly views: readonly IPrimitivePaneView[];

  /**
   * Creates the primitive.
   * @param paint Paint callback.
   * @param paintBehind Optional paint callback below the pane's series.
   */
  constructor(
    paint: (ctx: CanvasRenderingContext2D) => void,
    paintBehind?: (ctx: CanvasRenderingContext2D) => void
  ) {
    this.views = paintBehind
      ? [new PaintView(paintBehind, 'bottom'), new PaintView(paint)]
      : [new PaintView(paint)];
  }

  /**
   * Stores the update hook.
   * @param param Attachment parameters.
   */
  attached(param: SeriesAttachedParameter<Time>): void {
    this.requestUpdate = param.requestUpdate;
  }

  /** Drops the update hook. */
  detached(): void {
    this.requestUpdate = null;
  }

  /**
   * Returns pane views.
   * @return Views.
   */
  paneViews(): readonly IPrimitivePaneView[] {
    return this.views;
  }

  /** Requests a repaint. */
  update(): void {
    this.requestUpdate?.();
  }
}

/**
 * Series primitive with one price-axis label below the last price label
 * (the countdown to the bar close).
 */
export class AxisLabelPrimitive implements ISeriesPrimitive<Time> {
  private requestUpdate: (() => void) | null = null;

  /**
   * Creates the primitive.
   * @param label Returns the label to show now, or null for none.
   */
  constructor(
    private readonly label: () => {
      y: number;
      text: string;
      color: string;
      textColor: string;
    } | null
  ) {}

  /**
   * Stores the update hook.
   * @param param Attachment parameters.
   */
  attached(param: SeriesAttachedParameter<Time>): void {
    this.requestUpdate = param.requestUpdate;
  }

  /** Drops the update hook. */
  detached(): void {
    this.requestUpdate = null;
  }

  /**
   * Returns the label views.
   * @return One view, or none while no label is shown.
   */
  priceAxisViews(): readonly ISeriesPrimitiveAxisView[] {
    const label = this.label();
    if (!label) return [];
    return [
      {
        coordinate: () => label.y,
        text: () => label.text,
        textColor: () => label.textColor,
        backColor: () => label.color,
      },
    ];
  }

  /** Requests a repaint. */
  update(): void {
    this.requestUpdate?.();
  }
}
