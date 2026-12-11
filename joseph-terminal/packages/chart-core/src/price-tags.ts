/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Price tags: small DOM labels on full-width price lines, at
 * the right edge of the plot, with optional buttons (× to cancel an order,
 * × to close a position).
 *
 * Tags are plain DOM, not canvas, so their buttons are real buttons with
 * accessible names, keyboard focus and exact hit areas. The chart adapter
 * owns the container and calls `sync` on every frame with each tag's y
 * coordinate; tags outside the price pane are hidden.
 */

import type {OverlayAction, OverlayLayer} from './overlay-model';

/** Data attribute marking a tag element; its value is the tag key. */
export const TAG_ATTRIBUTE = 'data-price-tag';
/** Data attribute marking a tag button; its value is the action id. */
export const TAG_ACTION_ATTRIBUTE = 'data-price-tag-action';
/** Tag height in CSS pixels; the tag is centred on its line. */
export const TAG_HEIGHT_PX = 16;

/** One tag to show. */
export interface PriceTagSpec {
  /** Unique key, `${layerId}\u0000${modelId}`. */
  key: string;
  /** Layer of the line. */
  layerId: string;
  /** Model id of the line. */
  modelId: string;
  /** Text. */
  label: string;
  /** Background colour (CSS). */
  color: string;
  /** Buttons after the text. */
  actions: readonly OverlayAction[];
  /** Whether the line can be dragged by its tag (sets the cursor). */
  draggable: boolean;
  /** Line y in CSS pixels from the top of the price pane, or null. */
  y: number | null;
}

/** Plot geometry inside the container, in CSS pixels. */
export interface TagPlot {
  /** Left edge of the plot. */
  left: number;
  /** Plot width (price axes excluded). */
  width: number;
  /** Price pane height. */
  height: number;
}

/**
 * Returns whether a price line model shows a tag.
 * @param model Price line with optional `tag` and `actions`.
 * @param model.tag Tag flag.
 * @param model.actions Tag buttons.
 * @param model.fromMs Ray start; rays never get tags.
 * @return True for full-width lines with `tag` or buttons.
 */
export function hasTag(model: {
  tag?: boolean;
  actions?: readonly OverlayAction[];
  fromMs?: number;
}): boolean {
  return (
    model.fromMs === undefined &&
    (model.tag === true || (model.actions?.length ?? 0) > 0)
  );
}

/**
 * Lists the tags of visible layers.
 * @param layers Overlay layers.
 * @param yOf Y of a price (display number), or null when unplaceable.
 * @param colorOf Colour of a line model.
 * @param override Price shown instead of the model's (a line being dragged).
 * @return Tag specs in layer and model order.
 */
export function tagSpecs(
  layers: Iterable<OverlayLayer>,
  yOf: (price: number) => number | null,
  colorOf: (layer: OverlayLayer, index: number) => string,
  override?: {key: string; price: number} | null
): PriceTagSpec[] {
  const specs: PriceTagSpec[] = [];
  for (const layer of layers) {
    if (!layer.visible) continue;
    layer.models.forEach((model, index) => {
      if (model.kind !== 'price-line' || !hasTag(model)) return;
      const key = `${layer.layerId}\u0000${model.id}`;
      const price =
        override?.key === key ? override.price : Number(model.price);
      specs.push({
        key,
        layerId: layer.layerId,
        modelId: model.id,
        label: model.pending ? `${model.label} · pending` : model.label,
        color: colorOf(layer, index),
        actions: model.actions ?? [],
        draggable: model.draggable === true,
        y: Number.isFinite(price) ? yOf(price) : null,
      });
    });
  }
  return specs;
}

/**
 * Picks black or white text for a background colour.
 * @param color `#rgb`/`#rrggbb` colour; anything else gets white text.
 * @return `#000` or `#fff`.
 */
export function contrastText(color: string): string {
  const hex = /^#([0-9a-f]{3}|[0-9a-f]{6})/i.exec(color)?.[1];
  if (!hex) return '#fff';
  const full =
    hex.length === 3
      ? hex
          .split('')
          .map(c => c + c)
          .join('')
      : hex;
  const [r, g, b] = [0, 2, 4].map(i => parseInt(full.slice(i, i + 2), 16));
  // Relative luminance (sRGB weights, no gamma: enough to pick a side).
  return 0.299 * (r ?? 0) + 0.587 * (g ?? 0) + 0.114 * (b ?? 0) > 150
    ? '#000'
    : '#fff';
}

/** DOM layer of the tags of one chart. */
export class PriceTagLayer {
  private readonly root: HTMLDivElement;
  private readonly tags = new Map<
    string,
    {element: HTMLDivElement; signature: string}
  >();

  /**
   * Creates the layer inside a chart container.
   * @param container Chart container (positioned by the host).
   * @param onAction Called when a tag button is pressed.
   */
  constructor(
    private readonly container: HTMLElement,
    private readonly onAction: (
      layerId: string,
      modelId: string,
      actionId: string
    ) => void
  ) {
    const doc = container.ownerDocument;
    this.root = doc.createElement('div');
    this.root.className = 'jc-price-tags';
    Object.assign(this.root.style, {
      position: 'absolute',
      inset: '0',
      pointerEvents: 'none',
      overflow: 'hidden',
      zIndex: '3',
    });
    container.appendChild(this.root);
  }

  /**
   * Shows exactly these tags at their lines.
   * @param specs Tags.
   * @param plot Plot geometry.
   * @param fontFamily Font of the chart.
   */
  sync(
    specs: readonly PriceTagSpec[],
    plot: TagPlot,
    fontFamily: string
  ): void {
    const seen = new Set<string>();
    const right = Math.max(
      0,
      this.container.clientWidth - plot.left - plot.width
    );
    for (const spec of specs) {
      seen.add(spec.key);
      const signature = JSON.stringify([
        spec.label,
        spec.color,
        spec.actions,
        spec.draggable,
      ]);
      let entry = this.tags.get(spec.key);
      if (!entry || entry.signature !== signature) {
        entry?.element.remove();
        entry = {element: this.build(spec, fontFamily), signature};
        this.tags.set(spec.key, entry);
        this.root.appendChild(entry.element);
      }
      const visible = spec.y !== null && spec.y >= 0 && spec.y <= plot.height;
      const style = entry.element.style;
      style.display = visible ? 'flex' : 'none';
      if (visible && spec.y !== null) {
        style.top = `${Math.round(spec.y - TAG_HEIGHT_PX / 2)}px`;
        style.right = `${Math.round(right + 4)}px`;
      }
    }
    for (const [key, entry] of [...this.tags]) {
      if (!seen.has(key)) {
        entry.element.remove();
        this.tags.delete(key);
      }
    }
  }

  /**
   * Builds a tag element.
   * @param spec Tag.
   * @param fontFamily Chart font.
   * @return Element.
   */
  private build(spec: PriceTagSpec, fontFamily: string): HTMLDivElement {
    const doc = this.container.ownerDocument;
    const tag = doc.createElement('div');
    tag.setAttribute(TAG_ATTRIBUTE, spec.key);
    tag.setAttribute('data-testid', 'chart-price-tag');
    tag.setAttribute('data-layer-id', spec.layerId);
    tag.setAttribute('data-model-id', spec.modelId);
    tag.title = spec.label;
    const text = contrastText(spec.color);
    Object.assign(tag.style, {
      position: 'absolute',
      display: 'flex',
      alignItems: 'stretch',
      height: `${TAG_HEIGHT_PX}px`,
      maxWidth: '60%',
      borderRadius: '2px',
      background: spec.color,
      color: text,
      font: `11px ${fontFamily}`,
      lineHeight: `${TAG_HEIGHT_PX}px`,
      pointerEvents: 'auto',
      cursor: spec.draggable ? 'ns-resize' : 'default',
      userSelect: 'none',
      whiteSpace: 'nowrap',
    });
    const label = doc.createElement('span');
    label.textContent = spec.label;
    Object.assign(label.style, {
      padding: '0 5px',
      overflow: 'hidden',
      textOverflow: 'ellipsis',
    });
    tag.appendChild(label);
    for (const action of spec.actions) {
      const button = doc.createElement('button');
      button.type = 'button';
      button.textContent = action.glyph;
      button.title = action.title;
      button.setAttribute('aria-label', action.title);
      button.setAttribute(TAG_ACTION_ATTRIBUTE, action.id);
      Object.assign(button.style, {
        border: '0',
        borderLeft: `1px solid ${text === '#000' ? '#0003' : '#fff5'}`,
        background: 'transparent',
        color: text,
        font: 'inherit',
        lineHeight: 'inherit',
        padding: '0 5px',
        cursor: 'pointer',
      });
      button.addEventListener('click', event => {
        event.stopPropagation();
        this.onAction(spec.layerId, spec.modelId, action.id);
      });
      tag.appendChild(button);
    }
    return tag;
  }

  /** Removes the layer and its tags. */
  destroy(): void {
    this.tags.clear();
    this.root.remove();
  }
}

/**
 * Finds the tag (and the tag button) an event target is in.
 * @param target Event target.
 * @return Tag key and action id (null outside a button), or null outside
 *     any tag.
 */
export function tagHit(
  target: EventTarget | null
): {key: string; actionId: string | null} | null {
  if (!target || typeof (target as Element).closest !== 'function') {
    return null;
  }
  const element = target as Element;
  const tag = element.closest(`[${TAG_ATTRIBUTE}]`);
  if (!tag) return null;
  const button = element.closest(`[${TAG_ACTION_ATTRIBUTE}]`);
  return {
    key: tag.getAttribute(TAG_ATTRIBUTE) ?? '',
    actionId: button?.getAttribute(TAG_ACTION_ATTRIBUTE) ?? null,
  };
}
