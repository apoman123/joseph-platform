/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview `ChartPort`: Joseph's own chart abstraction.
 *
 * Only `src/adapters/lwc/`, the Lightweight Charts (LWC) adapter, may import
 * `lightweight-charts` (dependency-cruiser enforces it). Everything else
 * (features, drawing tools, indicator visualization) talks to this port, so
 * the renderer can be replaced without touching strategy logic or contracts.
 *
 * What crosses the port:
 *
 * - Times are UTC epoch milliseconds. The adapter converts them to the
 *   library's UTC seconds and to logical bar indices internally; neither
 *   leaves the adapter.
 * - Pixel coordinates are CSS pixels from the top-left corner of the price
 *   pane's plot area (right of the left comparison axis when it is shown).
 * - Prices in bars, events and transforms are display numbers (floats).
 *   Overlay models carry prices as contract decimal strings instead. A
 *   number read back from the chart (a pointer or drag price) must be
 *   rounded to the tick size and turned into a decimal string before it
 *   can become an order parameter.
 */

import type {
  BarCalendar,
  ChartType,
  PriceScaleMode,
  Timeframe,
} from '@joseph/contracts';
import type {
  OverlayLayer,
  OverlayLineStyle,
  OverlayTone,
} from './overlay-model';

/** Removes a registration (listener, layer, primitive). */
export type Disposer = () => void;

/**
 * Bar shaped for rendering only. Its prices are display numbers and must
 * never be fed back into order parameters.
 */
export interface ChartBar {
  /** Bar start (UTC ms). */
  timeMs: number;
  /** Opening price. */
  open: number;
  /** Highest price. */
  high: number;
  /** Lowest price. */
  low: number;
  /** Closing price. */
  close: number;
  /** Base volume. */
  volume: number;
  /** Whether the bar is final (closed). */
  final: boolean;
}

/** Series identity and presentation. */
export interface SeriesConfig {
  /** Canonical instrument id. */
  instrumentId: string;
  /** Bar resolution. */
  timeframe: Timeframe;
  /** Rendering style. Heikin Ashi is a display transform only. */
  chartType: ChartType;
  /** Price axis mode. */
  priceScale: PriceScaleMode;
  /** Tick size (decimal string); sets the axis precision and minimum move. */
  tickSize: string;
  /** Whether the volume pane is shown. */
  showVolume: boolean;
  /**
   * Session calendar of the instrument. Exchange calendars label the time
   * axis in exchange time and count off-chart time (future anchors, the
   * right margin) in session bars; `24x7` (the default) keeps UTC bars and
   * labels.
   */
  calendar?: BarCalendar;
  /** Unit appended to axis prices, e.g. `%` for yields (none by default). */
  priceUnit?: string;
  /**
   * IANA time zone of the time-axis and crosshair labels, chosen by the
   * user. Undefined keeps the default (exchange time for exchange
   * calendars, else UTC); daily and longer bars always keep the default, so
   * a bar's date never moves.
   */
  timeZone?: string;
}

/** Colours of a chart, resolved for the theme shown. */
export interface ChartAppearanceColors {
  /** Body of rising bars. */
  up: string;
  /** Body of falling bars. */
  down: string;
  /** Border of rising candles. */
  borderUp: string;
  /** Border of falling candles. */
  borderDown: string;
  /** Wick of rising candles. */
  wickUp: string;
  /** Wick of falling candles. */
  wickDown: string;
  /** Line and area charts. */
  line: string;
  /** Background, or the top of a gradient. */
  background: string;
  /** Bottom of a gradient background; null paints a solid background. */
  backgroundBottom: string | null;
  /** Vertical grid lines. */
  gridVert: string;
  /** Horizontal grid lines. */
  gridHorz: string;
  /** Crosshair lines. */
  crosshair: string;
  /** Scale text. */
  text: string;
  /** Scale borders and pane separators. */
  border: string;
  /** Watermark text. */
  watermark: string;
}

/**
 * Look and price-scale behaviour of a chart: the chart settings with every
 * value resolved (colours for the theme shown).
 */
export interface ChartAppearance {
  /** Colours. */
  colors: ChartAppearanceColors;
  /** Paint candle bodies. */
  bodyVisible: boolean;
  /** Paint candle borders. */
  bordersVisible: boolean;
  /** Paint candle wicks. */
  wicksVisible: boolean;
  /** Colour bars against the previous close instead of their own open. */
  colorOnPreviousClose: boolean;
  /** Width of line and area charts (1..4 px). */
  lineWidth: number;
  /** Baseline style: level as a percent of the pane's height from the bottom (0..100). */
  baselineLevelPercent: number;
  /** Price decimals on the scale; null derives them from the tick size. */
  precision: number | null;
  /** Show vertical grid lines. */
  gridVert: boolean;
  /** Show horizontal grid lines. */
  gridHorz: boolean;
  /** Crosshair dash style. */
  crosshairStyle: OverlayLineStyle;
  /** Scale text size in pixels. */
  textSize: number;
  /** Watermark text, or null for none. */
  watermark: string | null;
  /** Space above the highest price, as a share of the pane (0..0.4). */
  marginTop: number;
  /** Space below the lowest price, as a share of the pane (0..0.4). */
  marginBottom: number;
  /** Empty bars right of the last bar. */
  rightOffset: number;
  /** Fit the price scale to the bars in view. */
  autoScale: boolean;
  /** High prices at the bottom. */
  invertScale: boolean;
  /** Keep the price-to-bar ratio while the time scale zooms. */
  lockRatio: boolean;
  /**
   * Autoscale fits the price series only; when false it also fits the
   * canvas layers that report an `extent` (studies on the price pane).
   */
  priceOnly: boolean;
  /** Side of the main price scale. */
  scalePlacement: 'right' | 'left';
  /** Compared symbols share the main scale (in percent). */
  mergeCompare: boolean;
  /** Label the last price on the scale. */
  lastPriceLabel: boolean;
  /** Draw the last price line. */
  lastPriceLine: boolean;
  /** Label study values on their scales. */
  indicatorLabels: boolean;
}

/** Theme colors resolved from CSS design tokens. */
export interface ChartTheme {
  /** Canvas background. */
  background: string;
  /** Grid lines. */
  grid: string;
  /** Axis text. */
  text: string;
  /** Axis borders. */
  border: string;
  /** Rising bars and the `bid` tone. */
  bid: string;
  /** Falling bars and the `ask` and `danger` tones. */
  ask: string;
  /** User-authored marks. */
  user: string;
  /** Crosshair. */
  crosshair: string;
  /** Font family. */
  fontFamily: string;
  /** Warning/polled-data accent (additive, optional). */
  warning?: string;
  /** Replay provenance accent (additive, optional). */
  replay?: string;
  /** De-emphasized marks such as invalidated zones (additive, optional). */
  muted?: string;
}

/** Visible time range. */
export interface TimeRange {
  /** Inclusive start (UTC ms). */
  fromMs: number;
  /** Inclusive end (UTC ms). */
  toMs: number;
}

/** Pointer location in both pixel and data space. */
export interface ChartPoint {
  /** X in CSS pixels from the left edge of the plot area. */
  x: number;
  /** Y in CSS pixels from the top of the price pane. */
  y: number;
  /**
   * Time under the pointer (UTC ms), or null when there are no bars. The
   * LWC adapter reports the start of the bar slot under the pointer.
   */
  timeMs: number | null;
  /** Price under the pointer (display number); null outside the price pane. */
  price: number | null;
}

/** Pointer event emitted by the chart. */
export interface ChartPointerEvent extends ChartPoint {
  /** Mouse button (0 primary, 2 secondary). */
  button: number;
  /** Shift key pressed. */
  shiftKey: boolean;
  /** Ctrl/Meta key pressed. */
  modKey: boolean;
  /** Alt/Option key pressed. */
  altKey?: boolean;
  /**
   * Prevents the browser default and locks chart pan/zoom until the pointer
   * is released, so a tool can own the gesture.
   */
  preventDefault(): void;
  /**
   * The price line (draggable, or with a tag) under the pointer; set on
   * `contextMenu` only, so a feature can offer that line's own menu.
   */
  overlay?: OverlayTarget | null;
}

/** A model of an overlay layer. */
export interface OverlayTarget {
  /** Layer that owns the model. */
  layerId: string;
  /** Model id. */
  modelId: string;
}

/** A press on a draggable price line or a tag, released without moving. */
export interface OverlayClickEvent extends OverlayTarget {
  /** Whether the press was on the price scale (the line's axis label). */
  onScale: boolean;
}

/** A tag button pressed (see `PriceLineOverlay.actions`). */
export interface OverlayActionEvent extends OverlayTarget {
  /** The button's action id. */
  actionId: string;
}

/** Overlay drag completion. */
export interface OverlayDragEvent {
  /** Layer that owns the model. */
  layerId: string;
  /** Model id. */
  modelId: string;
  /**
   * Price where the drag ended. A display number: round it to the tick size
   * and convert it to a decimal string before any order uses it.
   */
  price: number;
}

/** Event payloads keyed by event name. */
export interface ChartEventMap {
  /** Crosshair moved (null when the pointer leaves the plot). */
  crosshairMove: ChartPoint | null;
  /** Primary-button press and release without moving more than a few pixels. */
  click: ChartPointerEvent;
  /** Secondary click / context menu request. */
  contextMenu: ChartPointerEvent;
  /** Pointer pressed. */
  pointerDown: ChartPointerEvent;
  /** Pointer moved. */
  pointerMove: ChartPointerEvent;
  /** Pointer released. */
  pointerUp: ChartPointerEvent;
  /** Visible range changed (pan, zoom or code); null when there are no bars. */
  visibleRangeChange: TimeRange | null;
  /** Draggable overlay released after moving. */
  overlayDragEnd: OverlayDragEvent;
  /** Draggable price line or tag pressed and released without moving. */
  overlayClick: OverlayClickEvent;
  /** Tag button pressed. */
  overlayAction: OverlayActionEvent;
  /** Container size changed (CSS pixels). */
  resize: {width: number; height: number};
  /**
   * The user changed automatic price scaling on the chart itself (dragging
   * the price scale turns it off, double-clicking it turns it back on).
   */
  autoScaleChange: {autoScale: boolean};
  /**
   * The user resized the panes below the price pane by dragging their
   * separators: each pane's share of the height, price pane first.
   */
  paneResize: {shares: readonly number[]};
}

/** Event names. */
export type ChartEventName = keyof ChartEventMap;

/** Pixel/data transforms valid for the current frame. */
export interface CoordinateTransform {
  /** Returns whether price coordinates use a logarithmic scale. */
  isLog?(): boolean;
  /**
   * Converts a time to an x coordinate.
   * @param timeMs UTC ms (bar start or arbitrary time).
   * @return X in CSS pixels, which may lie outside `0..width` (times beyond
   *     the data are extrapolated), or null when there are no bars.
   */
  timeToX(timeMs: number): number | null;
  /**
   * Converts a price to a y coordinate in the price pane.
   * @param price Display price.
   * @return Y in CSS pixels, or null while the price scale has no data.
   */
  priceToY(price: number): number | null;
  /**
   * Converts an x coordinate to a time.
   * @param x X in CSS pixels.
   * @return Time (UTC ms), or null when there are no bars.
   */
  xToTime(x: number): number | null;
  /**
   * Converts a y coordinate to a price.
   * @param y Y in CSS pixels.
   * @return Display price, or null outside the price pane or without data.
   */
  yToPrice(y: number): number | null;
  /** Plot width in CSS pixels (price axes excluded). */
  readonly width: number;
  /**
   * Left edge of the plot inside the chart container in CSS pixels (the
   * left comparison axis width); 0 when unset.
   */
  readonly left?: number;
  /** Price pane height in CSS pixels (volume and study panes excluded). */
  readonly height: number;
}

/**
 * Custom canvas layer used by drawing tools. `draw` is called on every
 * frame with fresh transforms, so anchors stay correct across zoom/resize.
 */
export interface CanvasLayer {
  /** Unique id. */
  readonly id: string;
  /**
   * Paint order among canvas layers; higher draws on top. All canvas layers
   * draw above overlay boxes and rays.
   */
  readonly zIndex: number;
  /**
   * Paints below the price series instead of above it (script `bgcolor`
   * bands); false by default.
   */
  readonly behind?: boolean;
  /**
   * Paints the layer.
   * @param ctx 2D context in CSS-pixel space (the device pixel ratio is
   *     already applied).
   * @param transform Coordinate transforms for this frame.
   */
  draw(ctx: CanvasRenderingContext2D, transform: CoordinateTransform): void;
  /**
   * Returns the range of prices the layer paints between two times, so
   * autoscale can fit it (studies on the price pane); optional.
   * @param fromMs First time in view (UTC ms).
   * @param toMs Last time in view (UTC ms).
   * @return Lowest and highest price, or null when nothing is painted.
   */
  extent?(fromMs: number, toMs: number): {min: number; max: number} | null;
}

/** One value of a study plotted in its own pane (display number only). */
export interface StudyPoint {
  /** Bar start (UTC ms); points for bars not on the chart are skipped. */
  timeMs: number;
  /** Plotted value. */
  value: number;
  /** Optional column color role (histograms only), e.g. bid for delta > 0. */
  tone?: OverlayTone;
  /**
   * Optional column opacity 0..1 (default 0.7), used with `tone`, e.g. faint
   * columns for estimated values next to measured ones.
   */
  opacity?: number;
}

/** Horizontal reference level inside a study pane (e.g. a threshold). */
export interface StudyLevel {
  /** Level value. */
  value: number;
  /** Axis label. */
  label: string;
  /** Color role. */
  tone: OverlayTone;
  /** Dash style. */
  lineStyle: OverlayLineStyle;
}

/**
 * Backend-computed values rendered in a separate pane below the price pane
 * (for example order-flow Delta %). The chart only draws them.
 */
export interface StudyPaneSpec {
  /** Unique id, e.g. `volume_delta:delta_pct`. */
  id: string;
  /** Short title painted in the pane. */
  title: string;
  /** Columns or a line. */
  style: 'histogram' | 'line';
  /** Values per bar. */
  points: readonly StudyPoint[];
  /** Reference levels. */
  levels?: readonly StudyLevel[];
  /** Decimal places on the pane's axis (default 2). */
  precision?: number;
  /** Provenance caption such as `as of 12:05 UTC (live)`. */
  caption?: string;
  /** Optional declarative canvas renderer sharing this study's time/value axes. */
  canvas?: CanvasLayer;
  /** Optional renderer painted below the pane's series (`bgcolor` bands). */
  background?: CanvasLayer;
  /** Finite value bounds including every custom plot/drawing in this pane. */
  range?: {min: number; max: number};
}

/**
 * Another instrument overlaid on the price pane for comparison. It uses its
 * own percentage axis on the left, so different price levels line up.
 */
export interface CompareSeriesSpec {
  /** Unique id (usually the instrument id). */
  id: string;
  /** Legend label. */
  label: string;
  /** Line color (CSS). */
  color: string;
  /** Display closes by bar start; bars not on the main series are skipped. */
  points: ReadonlyArray<{timeMs: number; value: number}>;
}

/** Serializable view state for workspace persistence. */
export interface ChartViewState {
  /** Visible range, if any. */
  visibleRange: TimeRange | null;
  /**
   * Bars whose slots lie inside the visible range, or null when the chart
   * has no bars or no range yet. Fractional edge slots count once.
   */
  visibleBars?: number | null;
}

/** The chart abstraction implemented by the LWC adapter and test fakes. */
export interface ChartPort {
  /**
   * Mounts into a container.
   * @param container Host element (sized by CSS).
   * @param theme Theme colors, applied once at mount.
   */
  mount(container: HTMLElement, theme: ChartTheme): void;
  /**
   * Sets series identity/presentation. When the instrument or timeframe
   * changes, clears the bars, overlay layers, study panes and comparisons,
   * so nothing from the previous venue stays on the chart.
   * @param config Series configuration.
   */
  setSeries(config: SeriesConfig): void;
  /**
   * Replaces all bars; the adapter sorts them and keeps the last bar given
   * for each time.
   * @param bars Bars in any order.
   */
  setBars(bars: readonly ChartBar[]): void;
  /**
   * Updates or appends the latest bar; out-of-order older bars are ignored.
   * @param bar Bar to apply.
   */
  updateBar(bar: ChartBar): void;
  /**
   * Adds an overlay layer or replaces the one with the same `layerId`.
   * @param layer Layer snapshot.
   */
  setOverlayLayer(layer: OverlayLayer): void;
  /**
   * Removes an overlay layer.
   * @param layerId Layer id.
   */
  removeOverlayLayer(layerId: string): void;
  /**
   * Adds a custom canvas layer or replaces the one with the same `id`.
   * @param layer Canvas layer.
   * @return Disposer removing the layer.
   */
  addCanvasLayer(layer: CanvasLayer): Disposer;
  /** Requests a repaint of canvas layers on the next frame. */
  invalidate(): void;
  /**
   * Returns transforms valid right now.
   * @return Coordinate transform, or null until both `mount` and `setSeries`
   *     have run.
   */
  transform(): CoordinateTransform | null;
  /**
   * Subscribes to an event.
   * @param event Event name.
   * @param handler Called with the event payload.
   * @return Disposer that unsubscribes the handler.
   */
  on<E extends ChartEventName>(
    event: E,
    handler: (payload: ChartEventMap[E]) => void
  ): Disposer;
  /**
   * Shows a synchronized crosshair from another chart. It is not emitted as
   * `crosshairMove`, so synchronized charts do not echo each other.
   * @param point Time (UTC ms) and display price, or null to hide. A null
   *     price shows the time line only (a chart of another symbol).
   */
  setCrosshair(point: {timeMs: number; price: number | null} | null): void;
  /**
   * Sets the visible range.
   * @param range Time range (the LWC adapter ignores it while it has no bars).
   */
  setVisibleRange(range: TimeRange): void;
  /**
   * Returns the span the loaded bars cover, so a feature can clamp a view
   * to real data instead of empty time.
   * @return First and last bar start (UTC ms), or null while there are no
   *     bars.
   */
  dataRange(): TimeRange | null;
  /** Fits all bars into view. */
  fitContent(): void;
  /**
   * Moves the view along the time axis by whole bars, keeping its width.
   * @param bars Bars to move; positive shows later bars, negative earlier.
   */
  scrollByBars(bars: number): void;
  /**
   * Returns whether the price axis fits the visible bars by itself.
   * @return True while automatic price scaling is on.
   */
  autoScale(): boolean;
  /**
   * Turns automatic price scaling on (fit the visible bars, as after a
   * reset) or off (keep the current price range while panning).
   * @param enabled Whether the price axis follows the visible bars.
   */
  setAutoScale(enabled: boolean): void;
  /**
   * Applies the chart's look and price-scale behaviour. Until it is called
   * the chart uses `defaultAppearance` of its mount theme.
   * @param appearance Resolved appearance.
   */
  setAppearance(appearance: ChartAppearance): void;
  /**
   * Shows text under the last price label, such as the time left until the
   * bar closes.
   * @param text Text, or null to hide it.
   */
  setCountdown(text: string | null): void;
  /**
   * Sets the shares of the chart height of the panes, price pane first, as
   * saved after a `paneResize`.
   * @param shares Shares per pane; ignored when the count differs from the
   *     panes shown.
   */
  setPaneShares(shares: readonly number[]): void;
  /**
   * Adds or replaces a study pane below the price (and volume) pane.
   * @param spec Study values and presentation.
   */
  setStudyPane(spec: StudyPaneSpec): void;
  /**
   * Removes a study pane.
   * @param id Study id.
   */
  removeStudyPane(id: string): void;
  /**
   * Replaces the comparison overlays (empty hides the comparison axis).
   * @param series Instruments to compare.
   */
  setCompareSeries(series: readonly CompareSeriesSpec[]): void;
  /**
   * Enables or disables built-in pan/zoom (disabled while a tool drags).
   * @param enabled Whether interaction is enabled.
   */
  setInteractive(enabled: boolean): void;
  /**
   * Captures view state.
   * @return Serializable state.
   */
  serialize(): ChartViewState;
  /**
   * Restores view state.
   * @param state Saved state.
   */
  restore(state: ChartViewState): void;
  /**
   * Renders a PNG screenshot.
   * @return Data URL or null when unsupported.
   */
  screenshot(): string | null;
  /** Releases every listener, primitive and DOM node. */
  destroy(): void;
}
