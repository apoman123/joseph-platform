/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Lightweight Charts (LWC, Apache-2.0) implementation of
 * `ChartPort`.
 *
 * This is the only module that imports `lightweight-charts`. It uses public
 * APIs only: series, price lines, the markers plugin and series primitives.
 *
 * Conversions at the boundary: port times (UTC ms) become LWC
 * `UTCTimestamp`s (whole seconds) and back; times map to LWC logical bar
 * indices through a `TimeIndex` built from the main series' bars, so
 * anchors before, between and after the bars still get a position; overlay
 * decimal strings become numbers only for drawing; DOM pointer positions
 * are shifted by the left comparison axis so they share the plot-area
 * origin of `CoordinateTransform`.
 */

import {
  AreaSeries,
  BarSeries,
  CandlestickSeries,
  ColorType,
  CrosshairMode,
  HistogramSeries,
  LineSeries,
  LineStyle,
  PriceScaleMode,
  TickMarkType,
  createChart,
  createSeriesMarkers,
  createTextWatermark,
  type AutoscaleInfo,
  type ChartOptions,
  type DeepPartial,
  type IChartApi,
  type IPriceLine,
  type ISeriesApi,
  type ISeriesMarkersPluginApi,
  type ISeriesPrimitive,
  type ISeriesPrimitiveAxisView,
  type ITextWatermarkPluginApi,
  type IPrimitivePaneRenderer,
  type IPrimitivePaneView,
  type Logical,
  type LogicalRange,
  type MouseEventParams,
  type SeriesAttachedParameter,
  type SeriesMarker,
  type SeriesType,
  type Time,
  type UTCTimestamp,
} from 'lightweight-charts';
import {barRises, defaultAppearance, labelTimeZone} from '../../appearance';
import type {
  CanvasLayer,
  ChartAppearance,
  ChartBar,
  ChartEventMap,
  ChartEventName,
  ChartPointerEvent,
  ChartPort,
  ChartTheme,
  ChartViewState,
  CompareSeriesSpec,
  CoordinateTransform,
  Disposer,
  SeriesConfig,
  StudyPaneSpec,
  TimeRange,
} from '../../chart-port';
import type {
  MarkerOverlay,
  OverlayLayer,
  OverlayLineStyle,
  PriceLineOverlay,
} from '../../overlay-model';
import {paintOverlays} from '../../overlay-painter';
import {PriceTagLayer, hasTag, tagHit, tagSpecs} from '../../price-tags';
import {DEFAULT_CHART_THEME, toneColor, withAlpha} from '../../theme';
import {TimeIndex} from '../../time-index';
import {
  timeScaleLabelsFor,
  zonedCrosshairLabel,
  zonedTickLabel,
  type TickLabelKind,
} from '../../time-scale';
import {heikinAshiBar, toHeikinAshi} from '../../transforms/heikin-ashi';
import {TIMEFRAME_MS, stepDecimals, type ChartType} from '@joseph/contracts';

/** Pixel tolerance for grabbing a draggable price line. */
const DRAG_TOLERANCE_PX = 6;
/** Movement (px) after which a press is a drag rather than a click. */
const CLICK_SLOP_PX = 4;
/** Share of the chart height given to the volume pane. */
const VOLUME_PANE_SHARE = 0.14;
/** Share of the chart height given to each study pane. */
const STUDY_PANE_SHARE = 0.16;
/** Smallest share kept for the price pane. */
const MIN_PRICE_PANE_SHARE = 0.45;

/** Tick label kinds by the chart library's tick mark type. */
const TICK_KINDS: Readonly<Record<TickMarkType, TickLabelKind>> = {
  [TickMarkType.Year]: 'year',
  [TickMarkType.Month]: 'month',
  [TickMarkType.DayOfMonth]: 'day',
  [TickMarkType.Time]: 'time',
  [TickMarkType.TimeWithSeconds]: 'seconds',
};

/**
 * Builds the time index of the main series' bars.
 * @param bars Bars on the main series.
 * @param config Series configuration (null before `setSeries`).
 * @return Index (session-aware for exchange calendars).
 */
function indexFor(
  bars: readonly ChartBar[],
  config: SeriesConfig | null
): TimeIndex {
  // Without a timeframe yet, extrapolate by one minute per bar.
  if (!config) return new TimeIndex(bars, 60_000);
  return new TimeIndex(
    bars,
    TIMEFRAME_MS[config.timeframe],
    config.calendar
      ? {calendar: config.calendar, timeframe: config.timeframe}
      : null
  );
}

/** Native objects backing one study pane. */
interface StudyState {
  /** Latest spec. */
  spec: StudyPaneSpec;
  /** Series in the study's pane. */
  series: ISeriesApi<'Histogram'> | ISeriesApi<'Line'> | null;
  /** Caption primitive attached to the series. */
  primitive: HostPrimitive | null;
  /** Shape the series was created with. */
  style: StudyPaneSpec['style'] | null;
}

/**
 * Converts milliseconds to an LWC UTC timestamp (whole seconds; the
 * shortest timeframe is one second, so no bar start loses precision).
 * @param timeMs UTC ms.
 * @return LWC time.
 */
function toTime(timeMs: number): UTCTimestamp {
  return Math.floor(timeMs / 1000) as UTCTimestamp;
}

/**
 * Maps an overlay line style to the LWC line style.
 * @param style Overlay line style.
 * @return LWC line style.
 */
function lineStyleOf(style: OverlayLineStyle): LineStyle {
  if (style === 'dashed') return LineStyle.Dashed;
  if (style === 'dotted') return LineStyle.Dotted;
  return LineStyle.Solid;
}

/** Fully transparent colour (hidden candle bodies). */
const TRANSPARENT = 'rgba(0, 0, 0, 0)';

/**
 * Builds the chart-wide library options of an appearance: background,
 * text, grid, crosshair, borders and the right margin.
 * @param look Appearance.
 * @return Partial chart options.
 */
export function chartOptionsFor(
  look: ChartAppearance
): DeepPartial<ChartOptions> {
  const c = look.colors;
  return {
    layout: {
      background: c.backgroundBottom
        ? {
            type: ColorType.VerticalGradient,
            topColor: c.background,
            bottomColor: c.backgroundBottom,
          }
        : {type: ColorType.Solid, color: c.background},
      textColor: c.text,
      fontSize: look.textSize,
      panes: {
        separatorColor: c.border,
        separatorHoverColor: withAlpha(c.crosshair, 0.35),
      },
    },
    grid: {
      vertLines: {color: c.gridVert, visible: look.gridVert},
      horzLines: {color: c.gridHorz, visible: look.gridHorz},
    },
    crosshair: {
      vertLine: {
        color: c.crosshair,
        style: lineStyleOf(look.crosshairStyle),
        labelBackgroundColor: c.border,
      },
      horzLine: {
        color: c.crosshair,
        style: lineStyleOf(look.crosshairStyle),
        labelBackgroundColor: c.border,
      },
    },
    timeScale: {borderColor: c.border, rightOffset: look.rightOffset},
  };
}

/**
 * Builds the style options of the main series for a chart type.
 * @param chartType Chart type.
 * @param look Appearance.
 * @return Series options (colours, visibility of parts, last price).
 */
export function seriesStyleFor(
  chartType: ChartType,
  look: ChartAppearance
): Record<string, unknown> {
  const c = look.colors;
  const common = {
    priceLineVisible: look.lastPriceLine,
    lastValueVisible: look.lastPriceLabel,
  };
  switch (chartType) {
    case 'bars':
      return {...common, upColor: c.up, downColor: c.down};
    case 'line':
      return {...common, color: c.line, lineWidth: look.lineWidth};
    case 'area':
      return {
        ...common,
        lineColor: c.line,
        lineWidth: look.lineWidth,
        topColor: withAlpha(c.line, 0.28),
        bottomColor: withAlpha(c.line, 0.02),
      };
    default:
      return {
        ...common,
        upColor: look.bodyVisible ? c.up : TRANSPARENT,
        downColor: look.bodyVisible ? c.down : TRANSPARENT,
        borderVisible: look.bordersVisible,
        borderUpColor: c.borderUp,
        borderDownColor: c.borderDown,
        wickVisible: look.wicksVisible,
        wickUpColor: c.wickUp,
        wickDownColor: c.wickDown,
      };
  }
}

/**
 * Maps the chart's price scale mode to the library's. Compared symbols
 * merged into the main scale need a relative scale, so a linear or log
 * scale then shows percent.
 * @param mode Chart price scale mode.
 * @param merged Whether compared symbols share the main scale.
 * @return Library mode.
 */
export function scaleModeFor(
  mode: SeriesConfig['priceScale'],
  merged: boolean
): PriceScaleMode {
  if (mode === 'indexed') return PriceScaleMode.IndexedTo100;
  if (mode === 'percent' || merged) return PriceScaleMode.Percentage;
  if (mode === 'log') return PriceScaleMode.Logarithmic;
  return PriceScaleMode.Normal;
}

/**
 * Converts a fractional logical index to an x coordinate.
 *
 * LWC 5.3 places whole indices only: `logicalToCoordinate` returns 0 for a
 * fraction, which would draw times inside a bar, in a session gap or at an
 * unaligned future anchor at the left edge. The x is interpolated linearly
 * between the two neighbouring whole indices, which are one bar spacing
 * apart. LWC places any whole index, with or without a bar, so past the
 * last bar (and before the first) the same pair extrapolates by the bar
 * spacing.
 * @param logical Logical index (fractions, negative and past-the-end values
 *     allowed).
 * @param indexToX Returns the x of a whole logical index, or null when the
 *     time scale is empty.
 * @return X coordinate, or null when the time scale is empty.
 */
export function logicalToX(
  logical: number,
  indexToX: (index: number) => number | null
): number | null {
  const lower = Math.floor(logical);
  const lowerX = indexToX(lower);
  if (lowerX === null || lower === logical) return lowerX;
  const upperX = indexToX(lower + 1);
  if (upperX === null) return null;
  return lowerX + (logical - lower) * (upperX - lowerX);
}

/**
 * Maps a marker model to an LWC marker.
 * @param marker Marker model.
 * @param theme Theme that resolves the marker's tone.
 * @param snap Returns the start of the bar containing a time, or null when
 *     there are no bars (the marker's own time is then used).
 * @return LWC marker.
 */
export function toLwcMarker(
  marker: MarkerOverlay,
  theme: ChartTheme,
  snap: (timeMs: number) => number | null
): SeriesMarker<Time> {
  const position =
    marker.position === 'above'
      ? 'aboveBar'
      : marker.position === 'below'
        ? 'belowBar'
        : 'inBar';
  const shape =
    marker.shape === 'arrow-up'
      ? 'arrowUp'
      : marker.shape === 'arrow-down'
        ? 'arrowDown'
        : marker.shape;
  return {
    time: toTime(snap(marker.timeMs) ?? marker.timeMs),
    position,
    shape,
    color: marker.color ?? toneColor(theme, marker.tone),
    text: marker.text ?? '',
  };
}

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
class HostPrimitive implements ISeriesPrimitive<Time> {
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
class AxisLabelPrimitive implements ISeriesPrimitive<Time> {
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

/** State of an in-progress price-line drag. */
interface DragState {
  /** Layer id. */
  layerId: string;
  /** Model id. */
  modelId: string;
  /** Native line being moved. */
  line: IPriceLine;
  /** Latest display price under the pointer. */
  price: number;
  /** Whether the pointer moved beyond CLICK_SLOP_PX since the press. */
  moved: boolean;
  /** Whether the press was on the price scale (the axis label). */
  onScale: boolean;
}

/**
 * `ChartPort` on Lightweight Charts. Pane 0 holds the price series and the
 * comparison lines; the volume pane (when shown) and one pane per study
 * follow below it.
 */
export class LwcChartPort implements ChartPort {
  private container: HTMLElement | null = null;
  private chart: IChartApi | null = null;
  private series: ISeriesApi<SeriesType> | null = null;
  private volume: ISeriesApi<'Histogram'> | null = null;
  private markers: ISeriesMarkersPluginApi<Time> | null = null;
  private primitive: HostPrimitive | null = null;
  private volumePrimitive: HostPrimitive | null = null;
  private readonly studies = new Map<string, StudyState>();
  private compareSpecs: readonly CompareSeriesSpec[] = [];
  private readonly compareSeries = new Map<string, ISeriesApi<'Line'>>();
  private theme: ChartTheme = DEFAULT_CHART_THEME;
  private config: SeriesConfig | null = null;
  /** Raw bars of the main series, sorted by time (never Heikin Ashi). */
  private bars: ChartBar[] = [];
  /** Maps times to the logical indices of `bars`; rebuilt when bars change. */
  private index = new TimeIndex([], 60_000);
  private readonly layers = new Map<string, OverlayLayer>();
  /**
   * Native price lines keyed `${layerId}\u0000${modelId}`. The separator is
   * NUL because printable ids never contain it, so a `${layerId}\u0000`
   * prefix selects exactly one layer's lines.
   */
  private readonly nativeLines = new Map<string, IPriceLine>();
  private readonly canvasLayers = new Map<string, CanvasLayer>();
  private readonly handlers = new Map<string, Set<(payload: never) => void>>();
  /** Undo actions for every DOM and LWC subscription made in `mount`. */
  private readonly cleanups: Disposer[] = [];
  private drag: DragState | null = null;
  /** DOM tags of price lines with `tag` or `actions`. */
  private tags: PriceTagLayer | null = null;
  /** Primary press in progress, to tell a click from a pan. */
  private press: {x: number; y: number; moved: boolean} | null = null;
  /** Pan/zoom state requested through `setInteractive`. */
  private interactive = true;
  /** Set while `setCrosshair` moves the crosshair, so it is not re-emitted. */
  private suppressCrosshair = false;
  /** Whether the last crosshair event was null, so a leave is emitted once. */
  private lastCrosshairNull = true;
  /**
   * The horizontal crosshair line's own visibility while a time-only synced
   * crosshair hides it, or null when it is shown as configured.
   */
  private hiddenHorzLine: {visible: boolean; labelVisible: boolean} | null =
    null;
  /** Appearance set through `setAppearance`; null uses the theme's. */
  private appearance: ChartAppearance | null = null;
  /** Text under the last price label, or null. */
  private countdown: string | null = null;
  /** Primitive showing `countdown`. */
  private countdownPrimitive: AxisLabelPrimitive | null = null;
  /** Watermark plugin of the price pane. */
  private watermark: ITextWatermarkPluginApi<Time> | null = null;
  /** Price span per bar kept while the ratio is locked. */
  private lockedRatio: number | null = null;
  /** Automatic scaling as last seen, to report user changes. */
  private lastAutoScale = true;
  /** Pane shares requested through `setPaneShares`. */
  private paneShares: readonly number[] | null = null;
  /** Pane shares as last applied or reported. */
  private appliedShares = '';

  /**
   * Mounts the chart; a second call while mounted does nothing.
   * @param container Host element.
   * @param theme Theme colors, used for the lifetime of the chart.
   */
  mount(container: HTMLElement, theme: ChartTheme): void {
    if (this.chart) return;
    this.container = container;
    this.theme = theme;
    const look = this.look();
    const base = chartOptionsFor(look);
    const chart = createChart(container, {
      ...base,
      autoSize: true,
      layout: {
        ...base.layout,
        fontFamily: theme.fontFamily,
        attributionLogo: false,
        panes: {...base.layout?.panes, enableResize: true},
      },
      leftPriceScale: {
        borderColor: look.colors.border,
        visible: false,
        mode: PriceScaleMode.Percentage,
      },
      timeScale: {
        ...base.timeScale,
        timeVisible: true,
        secondsVisible: false,
      },
      crosshair: {...base.crosshair, mode: CrosshairMode.Normal},
      localization: {locale: 'en-US'},
    });
    this.chart = chart;
    const onCrosshair = (param: MouseEventParams<Time>) =>
      void this.handleCrosshair(param);
    chart.subscribeCrosshairMove(onCrosshair);
    this.cleanups.push(() => void chart.unsubscribeCrosshairMove(onCrosshair));
    const onRange = (range: LogicalRange | null) => {
      this.emit(
        'visibleRangeChange',
        range ? this.logicalToRange(range) : null
      );
      this.keepRatio();
    };
    chart.timeScale().subscribeVisibleLogicalRangeChange(onRange);
    this.cleanups.push(
      () => void chart.timeScale().unsubscribeVisibleLogicalRangeChange(onRange)
    );
    this.listen('wheel', event => {
      if (!(event instanceof WheelEvent)) return;
      const rect = container.getBoundingClientRect();
      const side = this.mainScaleId();
      const axisWidth = chart.priceScale(side).width();
      // The axis canvas can report zero width before its next layout pass.
      // Keep an edge hit area so the wheel still reaches price zoom.
      const hitWidth = Math.max(axisWidth, 72);
      if (
        side === 'right'
          ? event.clientX < rect.right - hitWidth
          : event.clientX > rect.left + hitWidth
      ) {
        return;
      }
      const scale = chart.priceScale(side);
      const range = scale.getVisibleRange() ?? this.dataPriceRange();
      if (!range) return;
      event.preventDefault();
      event.stopPropagation();
      const factor = Math.exp(
        Math.max(-500, Math.min(500, event.deltaY)) * 0.001
      );
      const midpoint = (range.from + range.to) / 2;
      const halfWidth = ((range.to - range.from) * factor) / 2;
      scale.setVisibleRange({
        from: midpoint - halfWidth,
        to: midpoint + halfWidth,
      });
    });
    this.listen(
      'pointerdown',
      event => void this.handlePointer('pointerDown', event)
    );
    this.listen(
      'pointermove',
      event => void this.handlePointer('pointerMove', event)
    );
    this.listen(
      'pointerup',
      event => void this.handlePointer('pointerUp', event)
    );
    // Dragging the price scale turns automatic scaling off, double-clicking
    // it turns it back on, and dragging a pane separator resizes panes; the
    // library reports none of these, so they are read after the gesture.
    const check = () => void setTimeout(() => void this.checkUserChanges(), 0);
    this.listen('dblclick', check);
    this.listen('pointerup', check);
    this.listen('contextmenu', event => {
      event.preventDefault();
      // `contextmenu` is a PointerEvent in current browsers; `pointerEvent`
      // reads only fields that every MouseEvent has.
      const payload = this.pointerEvent(event as PointerEvent, 2);
      payload.overlay = this.overlayAt(event.target, payload.y);
      this.emit('contextMenu', payload);
    });
    this.tags = new PriceTagLayer(
      container,
      (layerId, modelId, actionId) =>
        void this.emit('overlayAction', {layerId, modelId, actionId})
    );
    this.cleanups.push(() => {
      this.tags?.destroy();
      this.tags = null;
    });
    if (typeof ResizeObserver !== 'undefined') {
      const observer = new ResizeObserver(entries => {
        const box = entries[0]?.contentRect;
        if (box) this.emit('resize', {width: box.width, height: box.height});
      });
      observer.observe(container);
      this.cleanups.push(() => void observer.disconnect());
    }
    this.applyLook();
    if (this.config) this.rebuildSeries();
  }

  /**
   * Returns the appearance in force.
   * @return Appearance set by `setAppearance`, else the theme's default.
   */
  private look(): ChartAppearance {
    return this.appearance ?? defaultAppearance(this.theme);
  }

  /**
   * Returns the id of the main price scale.
   * @return `right` or `left`, as placed by the appearance.
   */
  private mainScaleId(): 'left' | 'right' {
    return this.look().scalePlacement;
  }

  /**
   * Returns the id of the price scale of compared symbols.
   * @return The main scale when merged, else the other side.
   */
  private compareScaleId(): 'left' | 'right' {
    const main = this.mainScaleId();
    if (this.look().mergeCompare) return main;
    return main === 'right' ? 'left' : 'right';
  }

  /**
   * Applies the appearance.
   * @param appearance Resolved appearance.
   */
  setAppearance(appearance: ChartAppearance): void {
    const previous = this.look();
    this.appearance = appearance;
    if (!this.chart) return;
    if (appearance.lockRatio !== previous.lockRatio) this.lockedRatio = null;
    if (
      this.series &&
      (appearance.scalePlacement !== previous.scalePlacement ||
        appearance.mergeCompare !== previous.mergeCompare)
    ) {
      this.applyLook();
      this.rebuildSeries();
      return;
    }
    this.applyLook();
    if (this.series && this.config) {
      this.series.applyOptions(
        seriesStyleFor(this.config.chartType, appearance)
      );
      this.applySeriesOptions();
      if (
        appearance.colorOnPreviousClose !== previous.colorOnPreviousClose ||
        JSON.stringify(appearance.colors) !== JSON.stringify(previous.colors)
      ) {
        this.renderData();
      }
    }
    for (const study of this.studies.values()) {
      study.series?.applyOptions({
        lastValueVisible: appearance.indicatorLabels,
      });
      study.series?.priceScale().applyOptions({
        borderColor: appearance.colors.border,
      });
    }
    this.volume?.priceScale().applyOptions({
      borderColor: appearance.colors.border,
    });
    this.keepRatio();
    this.invalidate();
  }

  /**
   * Shows text under the last price label.
   * @param text Text, or null to hide it.
   */
  setCountdown(text: string | null): void {
    if (text === this.countdown) return;
    this.countdown = text;
    this.countdownPrimitive?.update();
  }

  /**
   * Sets pane shares, price pane first.
   * @param shares Shares; ignored while the pane count differs.
   */
  setPaneShares(shares: readonly number[]): void {
    this.paneShares = shares.length > 1 ? [...shares] : null;
    this.applyPaneSizes();
  }

  /**
   * Applies the chart-wide options, the price scales and the watermark of
   * the appearance.
   */
  private applyLook(): void {
    const chart = this.chart;
    if (!chart) return;
    const look = this.look();
    chart.applyOptions(chartOptionsFor(look));
    this.applyScales();
    const pane = chart.panes()[0];
    if (look.watermark && pane) {
      const options = {
        visible: true,
        horzAlign: 'center' as const,
        vertAlign: 'center' as const,
        lines: [
          {
            text: look.watermark,
            color: withAlpha(look.colors.watermark, 0.25),
            fontSize: 48,
            fontFamily: this.theme.fontFamily,
          },
        ],
      };
      if (this.watermark) this.watermark.applyOptions(options);
      else this.watermark = createTextWatermark(pane, options);
    } else if (this.watermark) {
      this.watermark.detach();
      this.watermark = null;
    }
  }

  /**
   * Configures both price scales: the main one (mode, inversion, autoscale,
   * margins) and the comparison one, shown only while compared symbols
   * have their own scale.
   */
  private applyScales(): void {
    const chart = this.chart;
    if (!chart) return;
    const look = this.look();
    const main = this.mainScaleId();
    const other = main === 'right' ? 'left' : 'right';
    const compares = this.compareSpecs.length > 0;
    const margins = {top: look.marginTop, bottom: look.marginBottom};
    chart.priceScale(main).applyOptions({
      visible: true,
      mode: scaleModeFor(
        this.config?.priceScale ?? 'linear',
        compares && look.mergeCompare
      ),
      invertScale: look.invertScale,
      scaleMargins: margins,
      borderColor: look.colors.border,
      ...(look.lockRatio ? {} : {autoScale: look.autoScale}),
    });
    chart.priceScale(other).applyOptions({
      visible: compares && !look.mergeCompare,
      mode: PriceScaleMode.Percentage,
      invertScale: look.invertScale,
      scaleMargins: margins,
      borderColor: look.colors.border,
    });
    this.lastAutoScale = chart.priceScale(main).options().autoScale;
    this.reflectScale();
  }

  /**
   * Mirrors the price scale the library uses onto the container's data
   * attributes (`data-scale-mode`, `data-scale-invert`, `data-scale-auto`,
   * `data-scale-side`), read back from the library, so browser tests and
   * tools can check what is drawn.
   */
  private reflectScale(): void {
    const chart = this.chart;
    const container = this.container;
    if (!chart || !container) return;
    const options = chart.priceScale(this.mainScaleId()).options();
    const modes: Record<number, string> = {
      [PriceScaleMode.Normal]: 'linear',
      [PriceScaleMode.Logarithmic]: 'log',
      [PriceScaleMode.Percentage]: 'percent',
      [PriceScaleMode.IndexedTo100]: 'indexed',
    };
    container.dataset.scaleMode = modes[options.mode] ?? 'linear';
    container.dataset.scaleInvert = String(options.invertScale);
    container.dataset.scaleAuto = String(options.autoScale);
    container.dataset.scaleSide = this.mainScaleId();
  }

  /**
   * Keeps the price span per bar while the ratio is locked: the first call
   * after locking records it, later calls rescale the price axis around
   * its middle when the time scale zooms.
   */
  private keepRatio(): void {
    const chart = this.chart;
    if (!chart || !this.look().lockRatio) return;
    const logical = chart.timeScale().getVisibleLogicalRange();
    const scale = chart.priceScale(this.mainScaleId());
    const price = scale.getVisibleRange() ?? this.dataPriceRange();
    if (!logical || !price) return;
    const bars = logical.to - logical.from;
    if (!(bars > 0)) return;
    if (this.lockedRatio === null) {
      this.lockedRatio = (price.to - price.from) / bars;
      return;
    }
    const span = this.lockedRatio * bars;
    const middle = (price.from + price.to) / 2;
    if (Math.abs(span - (price.to - price.from)) < 1e-12) return;
    scale.setVisibleRange({from: middle - span / 2, to: middle + span / 2});
  }

  /**
   * Reports changes the user made with the chart's own gestures: automatic
   * scaling (price-scale drag or double click) and pane sizes.
   */
  private checkUserChanges(): void {
    const chart = this.chart;
    if (!chart) return;
    const auto = chart.priceScale(this.mainScaleId()).options().autoScale;
    if (auto !== this.lastAutoScale && !this.look().lockRatio) {
      this.lastAutoScale = auto;
      this.reflectScale();
      this.emit('autoScaleChange', {autoScale: auto});
    }
    const shares = this.currentShares();
    const key = JSON.stringify(shares);
    if (shares && key !== this.appliedShares) {
      this.appliedShares = key;
      this.emit('paneResize', {shares});
    }
  }

  /**
   * Returns each pane's share of the height, rounded to 0.001.
   * @return Shares, price pane first, or null with a single pane.
   */
  private currentShares(): number[] | null {
    const panes = this.chart?.panes() ?? [];
    if (panes.length <= 1) return null;
    const factors = panes.map(pane => pane.getStretchFactor());
    const total = factors.reduce((sum, value) => sum + value, 0);
    if (!(total > 0)) return null;
    return factors.map(value => Math.round((value / total) * 1000) / 1000);
  }

  /**
   * Fits the price scale to the main series and, unless the appearance
   * scales the price chart only, to the extents canvas layers report for
   * the bars in view.
   * @param original The library's range of the main series.
   * @return Autoscale range.
   */
  private autoscaleRange(
    original: () => AutoscaleInfo | null
  ): AutoscaleInfo | null {
    const base = original();
    const chart = this.chart;
    if (!chart || this.look().priceOnly) return base;
    const logical = chart.timeScale().getVisibleLogicalRange();
    if (!logical) return base;
    const fromMs = this.index.toTime(logical.from);
    const toMs = this.index.toTime(logical.to);
    if (fromMs === null || toMs === null) return base;
    let min = base?.priceRange?.minValue ?? Number.POSITIVE_INFINITY;
    let max = base?.priceRange?.maxValue ?? Number.NEGATIVE_INFINITY;
    for (const layer of this.canvasLayers.values()) {
      let extent: {min: number; max: number} | null = null;
      try {
        extent = layer.extent?.(fromMs, toMs) ?? null;
      } catch {
        // A faulty layer must not break scaling.
      }
      if (
        extent &&
        Number.isFinite(extent.min) &&
        Number.isFinite(extent.max)
      ) {
        min = Math.min(min, extent.min);
        max = Math.max(max, extent.max);
      }
    }
    if (!Number.isFinite(min) || !Number.isFinite(max)) return base;
    return {
      priceRange: {minValue: min, maxValue: max},
      ...(base?.margins ? {margins: base.margins} : {}),
    };
  }

  /**
   * Adds a DOM listener on the container and tracks its removal. It listens
   * in the capture phase because the library handles pointer events on its
   * own child elements; capturing on the container sees each event first.
   * @param type Event type.
   * @param handler Handler.
   */
  private listen(type: string, handler: (event: Event) => void): void {
    const container = this.container;
    if (!container) return;
    container.addEventListener(type, handler, {capture: true});
    this.cleanups.push(
      () => void container.removeEventListener(type, handler, {capture: true})
    );
  }

  /**
   * Applies series configuration. A new chart type rebuilds the main series;
   * a new instrument or timeframe also drops bars, overlays, studies and
   * comparisons.
   * @param config Series configuration.
   */
  setSeries(config: SeriesConfig): void {
    const previous = this.config;
    this.config = config;
    this.index = indexFor(this.bars, config);
    const switched =
      previous !== null &&
      (previous.instrumentId !== config.instrumentId ||
        previous.timeframe !== config.timeframe);
    if (switched) {
      // Venue/instrument switches must never show the old venue's overlays,
      // studies or comparisons.
      this.bars = [];
      for (const id of [...this.layers.keys()]) {
        this.removeOverlayLayer(id);
      }
      this.removeAuxSeries();
      this.studies.clear();
      this.removeCompareSeries();
      this.compareSpecs = [];
    }
    if (!this.chart) return;
    if (!previous || previous.chartType !== config.chartType || !this.series) {
      this.rebuildSeries();
    } else {
      this.applySeriesOptions();
      const dataChanged = switched || previous.showVolume !== config.showVolume;
      if (dataChanged) {
        this.rebuildAux();
        this.buildCompareSeries();
        this.renderData();
      } else {
        // Same bars: a new session calendar (sessions load in chunks), tick
        // size or scale needs no redraw of every bar, only a repaint.
        this.invalidate();
      }
    }
  }

  /** Recreates the main series for the current chart type. */
  private rebuildSeries(): void {
    const chart = this.chart;
    const config = this.config;
    if (!chart || !config) return;
    for (const line of this.nativeLines.values()) {
      this.series?.removePriceLine(line);
    }
    this.nativeLines.clear();
    this.markers?.detach();
    if (this.primitive) this.series?.detachPrimitive(this.primitive);
    if (this.countdownPrimitive) {
      this.series?.detachPrimitive(this.countdownPrimitive);
    }
    this.removeAuxSeries();
    this.removeCompareSeries();
    if (this.series) chart.removeSeries(this.series);
    const look = this.look();
    const common = {
      priceScaleId: this.mainScaleId(),
      autoscaleInfoProvider: (original: () => AutoscaleInfo | null) =>
        this.autoscaleRange(original),
      ...seriesStyleFor(config.chartType, look),
    };
    switch (config.chartType) {
      case 'bars':
        this.series = chart.addSeries(BarSeries, common);
        break;
      case 'line':
        this.series = chart.addSeries(LineSeries, common);
        break;
      case 'area':
        this.series = chart.addSeries(AreaSeries, common);
        break;
      default:
        this.series = chart.addSeries(CandlestickSeries, common);
    }
    this.markers = createSeriesMarkers(this.series, []);
    this.primitive = new HostPrimitive(
      ctx => void this.paint(ctx, false),
      ctx => void this.paint(ctx, true)
    );
    this.series.attachPrimitive(this.primitive);
    this.countdownPrimitive = new AxisLabelPrimitive(() =>
      this.countdownLabel()
    );
    this.series.attachPrimitive(this.countdownPrimitive);
    this.applyScales();
    this.applySeriesOptions();
    this.buildAuxSeries();
    this.buildCompareSeries();
    this.renderData();
    for (const layer of this.layers.values()) {
      this.applyNativeLayer(layer);
    }
    this.refreshMarkers();
  }

  /**
   * Returns the countdown label: below the last price label, in the last
   * bar's colour.
   * @return Label, or null while hidden or without bars.
   */
  private countdownLabel(): {
    y: number;
    text: string;
    color: string;
    textColor: string;
  } | null {
    const text = this.countdown;
    const series = this.series;
    const last = this.bars.at(-1);
    const look = this.look();
    if (!text || !series || !last || !look.lastPriceLabel) return null;
    const y = series.priceToCoordinate(last.close);
    if (y === null) return null;
    const rises = barRises(
      last,
      this.bars.at(-2) ?? null,
      look.colorOnPreviousClose
    );
    return {
      // One label height below the last price label.
      y: y + look.textSize + 6,
      text,
      color: rises ? look.colors.up : look.colors.down,
      textColor: '#ffffff',
    };
  }

  /**
   * Removes auxiliary series and their empty panes, optionally keeping volume.
   * @param keepVolume Whether to retain the volume series and its scale;
   *     defaults to false for instrument, timeframe or main-series changes.
   */
  private removeAuxSeries(keepVolume = false): void {
    const chart = this.chart;
    if (!chart) return;
    if (this.volume && !keepVolume) {
      if (this.volumePrimitive) {
        this.volume.detachPrimitive(this.volumePrimitive);
      }
      chart.removeSeries(this.volume);
      this.volume = null;
      this.volumePrimitive = null;
    }
    for (const study of this.studies.values()) {
      if (study.series) {
        if (study.primitive) study.series.detachPrimitive(study.primitive);
        chart.removeSeries(study.series);
      }
      study.series = null;
      study.primitive = null;
      study.style = null;
    }
    // Walk backwards: removing a pane renumbers the panes after it. Pane 0
    // (price) always stays.
    const panes = chart.panes();
    for (let index = panes.length - 1; index > 0; index -= 1) {
      if ((panes[index]?.getSeries().length ?? 0) === 0) {
        chart.removePane(index);
      }
    }
  }

  /**
   * Creates the volume pane (when shown) and one pane per study, then sizes
   * the panes so the price pane keeps most of the height.
   */
  private buildAuxSeries(): void {
    const chart = this.chart;
    const config = this.config;
    if (!chart || !config) return;
    let pane = 1;
    if (config.showVolume && !this.volume) {
      this.volume = chart.addSeries(
        HistogramSeries,
        {
          priceFormat: {type: 'volume'},
          lastValueVisible: false,
          priceLineVisible: false,
        },
        pane
      );
      this.volume.priceScale().applyOptions({
        scaleMargins: {top: 0.12, bottom: 0},
        borderColor: this.look().colors.border,
      });
      this.volumePrimitive = new HostPrimitive(
        ctx => void this.paintPaneTitle(ctx, 'Volume', undefined)
      );
      this.volume.attachPrimitive(this.volumePrimitive);
    }
    if (this.volume) pane += 1;
    for (const study of this.studies.values()) {
      this.createStudySeries(study, pane);
      pane += 1;
    }
    this.applyPaneSizes();
  }

  /**
   * Creates the native series of one study in a given pane, with its
   * reference levels as price lines and a title primitive.
   * @param study Study state, updated with the created objects.
   * @param pane Pane index.
   */
  private createStudySeries(study: StudyState, pane: number): void {
    const chart = this.chart;
    if (!chart) return;
    const precision = study.spec.precision ?? 2;
    const common = {
      // The range is read on every autoscale, so a new range (a forming
      // bar's new value) needs no rebuild of the pane.
      autoscaleInfoProvider: (original: () => AutoscaleInfo | null) => {
        const range = study.spec.range;
        return range
          ? {priceRange: {minValue: range.min, maxValue: range.max}}
          : original();
      },
      priceFormat: {
        type: 'price' as const,
        precision,
        minMove: 1 / 10 ** precision,
      },
      lastValueVisible: this.look().indicatorLabels,
      priceLineVisible: false,
    };
    const series =
      study.spec.style === 'line'
        ? chart.addSeries(
            LineSeries,
            {
              ...common,
              color: study.spec.canvas ? 'transparent' : this.theme.text,
              lineWidth: 2,
            },
            pane
          )
        : chart.addSeries(HistogramSeries, {...common}, pane);
    series.priceScale().applyOptions({
      scaleMargins: {top: 0.18, bottom: 0.08},
      borderColor: this.look().colors.border,
    });
    for (const level of study.spec.levels ?? []) {
      series.createPriceLine({
        price: level.value,
        color: withAlpha(toneColor(this.theme, level.tone), 0.8),
        lineWidth: 1,
        lineStyle: lineStyleOf(level.lineStyle),
        axisLabelVisible: true,
        title: level.label,
      });
    }
    const paneLayer = (
      ctx: CanvasRenderingContext2D,
      layer: CanvasLayer | undefined
    ) => {
      const transform = this.transform();
      if (!transform || !layer) return;
      ctx.save();
      try {
        layer.draw(ctx, {
          ...transform,
          height: chart.paneSize(pane).height,
          priceToY: value => series.priceToCoordinate(value),
          yToPrice: y => series.coordinateToPrice(y),
        });
      } catch {
        // A faulty study layer must not break chart rendering.
      } finally {
        ctx.restore();
      }
    };
    const primitive = new HostPrimitive(
      ctx => {
        paneLayer(ctx, study.spec.canvas);
        this.paintPaneTitle(ctx, study.spec.title, study.spec.caption);
      },
      ctx => void paneLayer(ctx, study.spec.background)
    );
    series.attachPrimitive(primitive);
    study.series = series;
    study.primitive = primitive;
    study.style = study.spec.style;
  }

  /**
   * Sizes the panes: the shares from `setPaneShares` when they match the
   * panes shown, else the volume's own share and study panes fitted around
   * the minimum price share.
   */
  private applyPaneSizes(): void {
    const panes = this.chart?.panes() ?? [];
    if (panes.length <= 1) return;
    const saved = this.paneShares;
    if (
      saved &&
      saved.length === panes.length &&
      saved.every(share => Number.isFinite(share) && share > 0)
    ) {
      saved.forEach((share, i) => void panes[i]?.setStretchFactor(share));
      this.appliedShares = JSON.stringify(this.currentShares());
      return;
    }
    const shares = panes
      .slice(1)
      .map((_, i) =>
        i === 0 && this.volume ? VOLUME_PANE_SHARE : STUDY_PANE_SHARE
      );
    // Volume keeps its own share as studies accumulate. Only study panes
    // shrink, so adding indicators cannot squeeze the histogram away.
    const auxTotal = shares.reduce((sum, share) => sum + share, 0);
    const volumeShare = this.volume ? VOLUME_PANE_SHARE : 0;
    const studyTotal = auxTotal - volumeShare;
    const scale =
      1 - auxTotal < MIN_PRICE_PANE_SHARE
        ? (1 - MIN_PRICE_PANE_SHARE - volumeShare) / studyTotal
        : 1;
    panes[0]?.setStretchFactor(1 - volumeShare - studyTotal * scale);
    shares.forEach((share, i) => {
      panes[i + 1]?.setStretchFactor(
        i === 0 && this.volume ? share : share * scale
      );
    });
    // Only a user's drag away from these sizes is reported.
    this.appliedShares = JSON.stringify(this.currentShares());
  }

  /**
   * Paints a pane title and optional provenance caption at the top-left.
   * @param ctx Context in CSS pixels.
   * @param title Title.
   * @param caption Optional caption.
   */
  private paintPaneTitle(
    ctx: CanvasRenderingContext2D,
    title: string,
    caption: string | undefined
  ): void {
    const text = caption ? `${title} · ${caption}` : title;
    ctx.save();
    ctx.font = `11px ${this.theme.fontFamily}`;
    ctx.textBaseline = 'middle';
    const width = ctx.measureText(text).width;
    ctx.fillStyle = withAlpha(this.theme.background, 0.85);
    ctx.fillRect(6, 4, width + 8, 16);
    ctx.fillStyle = this.theme.text;
    ctx.fillText(text, 10, 12);
    ctx.restore();
  }

  /** Removes every comparison series. */
  private removeCompareSeries(): void {
    for (const series of this.compareSeries.values()) {
      this.chart?.removeSeries(series);
    }
    this.compareSeries.clear();
  }

  /** Creates comparison series on the left percentage axis. */
  private buildCompareSeries(): void {
    const chart = this.chart;
    if (!chart) return;
    for (const spec of this.compareSpecs) {
      const series = chart.addSeries(
        LineSeries,
        {
          priceScaleId: this.compareScaleId(),
          color: spec.color,
          lineWidth: 2,
          title: spec.label,
          lastValueVisible: true,
          priceLineVisible: false,
          crosshairMarkerVisible: false,
        },
        0
      );
      this.compareSeries.set(spec.id, series);
    }
    this.applyScales();
  }

  /**
   * Adds or replaces a study pane while retaining volume and its scale.
   * @param spec Study spec.
   */
  setStudyPane(spec: StudyPaneSpec): void {
    const existing = this.studies.get(spec.id);
    // Only new values can be pushed in place. A new style needs another
    // series type and new levels need new price lines, so either rebuilds
    // the auxiliary panes.
    if (
      existing &&
      existing.series &&
      existing.style === spec.style &&
      existing.spec.precision === spec.precision &&
      JSON.stringify(existing.spec.levels ?? []) ===
        JSON.stringify(spec.levels ?? [])
    ) {
      existing.spec = spec;
      this.renderStudy(existing);
      existing.primitive?.update();
      return;
    }
    if (existing) {
      // Keep the old native handles until rebuildAux removes them. Losing
      // them here leaves an orphan series sharing the new volume pane.
      existing.spec = spec;
    } else {
      this.studies.set(spec.id, {
        spec,
        series: null,
        primitive: null,
        style: null,
      });
    }
    this.rebuildAux();
  }

  /**
   * Removes a study pane and rebuilds studies while retaining volume.
   * @param id Study id.
   */
  removeStudyPane(id: string): void {
    if (!this.studies.has(id)) return;
    this.removeAuxSeries(true);
    this.studies.delete(id);
    this.buildAuxSeries();
    this.renderAuxData();
  }

  /**
   * Replaces comparison overlays. Series are recreated only when the ids or
   * colors change; otherwise only their data is pushed.
   * @param series Instruments to compare.
   */
  setCompareSeries(series: readonly CompareSeriesSpec[]): void {
    const sameShape =
      series.length === this.compareSpecs.length &&
      series.every(
        (spec, i) =>
          spec.id === this.compareSpecs[i]?.id &&
          spec.color === this.compareSpecs[i]?.color
      );
    this.compareSpecs = series;
    if (!this.chart || !this.series) return;
    if (!sameShape) {
      this.removeCompareSeries();
      this.buildCompareSeries();
    }
    this.renderCompare();
  }

  /** Rebuilds study panes, preserving an enabled volume series and its scale. */
  private rebuildAux(): void {
    if (!this.chart || !this.series) return;
    this.removeAuxSeries(this.config?.showVolume === true);
    this.buildAuxSeries();
    this.renderAuxData();
  }

  /**
   * Returns the bar start times currently on the main series.
   * @return Set of times (UTC ms).
   */
  private barTimes(): Set<number> {
    return new Set(this.bars.map(bar => bar.timeMs));
  }

  /**
   * Pushes one study's points (only bars present on the main series).
   * @param study Study state.
   * @param times Main series bar times.
   */
  private renderStudy(study: StudyState, times = this.barTimes()): void {
    if (!study.series) return;
    // All series share one time scale. A point at a time with no main bar
    // would add a slot and shift the logical indices that `this.index`
    // derives from the main bars alone.
    const points = study.spec.points
      .filter(point => times.has(point.timeMs) && Number.isFinite(point.value))
      .sort((a, b) => a.timeMs - b.timeMs)
      .map(point => ({
        time: toTime(point.timeMs),
        value: point.value,
        ...(point.tone && study.spec.style === 'histogram'
          ? {
              color: withAlpha(
                toneColor(this.theme, point.tone),
                point.opacity ?? 0.7
              ),
            }
          : {}),
      }));
    study.series.setData(points);
  }

  /**
   * Pushes comparison closes (only bars present on the main series, for the
   * same time-scale reason as `renderStudy`).
   */
  private renderCompare(): void {
    const times = this.barTimes();
    for (const spec of this.compareSpecs) {
      const series = this.compareSeries.get(spec.id);
      if (!series) continue;
      series.setData(
        spec.points
          .filter(p => times.has(p.timeMs) && Number.isFinite(p.value))
          .sort((a, b) => a.timeMs - b.timeMs)
          .map(p => ({time: toTime(p.timeMs), value: p.value}))
      );
    }
  }

  /** Pushes volume, study and comparison data. */
  private renderAuxData(): void {
    this.volume?.setData(this.bars.map(bar => this.toVolumePoint(bar)));
    const times = this.barTimes();
    for (const study of this.studies.values()) {
      this.renderStudy(study, times);
    }
    this.renderCompare();
  }

  /** Applies the config's price format, time labels and price scale mode. */
  private applySeriesOptions(): void {
    const config = this.config;
    if (!config || !this.series || !this.chart) return;
    const look = this.look();
    const precision =
      look.precision ?? Math.min(10, stepDecimals(config.tickSize));
    const unit = config.priceUnit ?? '';
    this.series.applyOptions({
      priceFormat: {
        type: 'price',
        precision,
        minMove:
          look.precision === null ? Number(config.tickSize) : 10 ** -precision,
      },
    });
    // Labels follow the user's zone, else exchange time on exchange
    // calendars; 24x7 keeps the library's UTC labels (null restores the
    // defaults). LWC passes times in seconds, hence the `* 1000`.
    const timeframe = config.timeframe;
    const zone = labelTimeZone(timeframe, config.calendar, config.timeZone);
    if (this.container) this.container.dataset.labelZone = zone ?? 'UTC';
    this.chart.applyOptions({
      localization: {
        locale: 'en-US',
        priceFormatter: (price: number) =>
          `${price.toLocaleString('en-US', {
            minimumFractionDigits: precision,
            maximumFractionDigits: precision,
          })}${unit}`,
        timeFormatter: zone
          ? (time: Time) =>
              zonedCrosshairLabel(Number(time) * 1000, timeframe, zone)
          : null,
      },
      timeScale: {
        tickMarkFormatter: (time: Time, type: TickMarkType) =>
          zone
            ? zonedTickLabel(Number(time) * 1000, TICK_KINDS[type], zone)
            : null,
      },
    });
    this.applyScales();
    // Seconds bars need seconds on the axis and crosshair label; daily and
    // longer bars (1d, 1w, 1M) show dates only.
    this.chart.applyOptions({timeScale: timeScaleLabelsFor(config.timeframe)});
  }

  /**
   * Replaces bars.
   * @param bars Bars in any order; the last bar given for a time wins.
   */
  setBars(bars: readonly ChartBar[]): void {
    const byTime = new Map<number, ChartBar>();
    for (const bar of bars) {
      byTime.set(bar.timeMs, bar);
    }
    this.bars = [...byTime.values()].sort((a, b) => a.timeMs - b.timeMs);
    this.index = indexFor(this.bars, this.config);
    this.renderData();
    this.refreshMarkers();
  }

  /**
   * Updates the latest bar; older bars are ignored (out-of-order safety).
   * @param bar Bar.
   */
  updateBar(bar: ChartBar): void {
    const last = this.bars.at(-1);
    if (last && bar.timeMs < last.timeMs) return;
    const appended = !last || bar.timeMs > last.timeMs;
    if (appended) {
      this.bars.push(bar);
      this.index = indexFor(this.bars, this.config);
    } else {
      this.bars[this.bars.length - 1] = bar;
    }
    if (!this.series || !this.config) return;
    let display = bar;
    if (this.config.chartType === 'heikin_ashi') {
      // A Heikin Ashi open depends on every earlier bar, so the previous HA
      // bar is recomputed from the raw history.
      const previousRaw = this.bars.at(-2) ?? null;
      const previousHa = previousRaw
        ? (toHeikinAshi(this.bars.slice(0, -1)).at(-1) ?? null)
        : null;
      display = heikinAshiBar(bar, previousHa);
    }
    const previousDisplay =
      this.config.chartType === 'heikin_ashi'
        ? (toHeikinAshi(this.bars.slice(0, -1)).at(-1) ?? null)
        : (this.bars.at(-2) ?? null);
    this.series.update(this.toSeriesPoint(display, previousDisplay));
    if (appended) {
      // Studies and comparisons may already hold a value for the new bar.
      this.renderAuxData();
    } else {
      this.volume?.update(this.toVolumePoint(bar));
    }
  }

  /**
   * Converts a bar to the main series data shape (close only for line and
   * area charts). When bars are coloured on the previous close, each OHLC
   * point carries its own colours.
   * @param bar Bar.
   * @param previous Previous displayed bar, or null.
   * @return LWC data point.
   */
  private toSeriesPoint(bar: ChartBar, previous: ChartBar | null = null) {
    const time = toTime(bar.timeMs);
    if (
      this.config?.chartType === 'line' ||
      this.config?.chartType === 'area'
    ) {
      return {time, value: bar.close};
    }
    const look = this.look();
    const point = {
      time,
      open: bar.open,
      high: bar.high,
      low: bar.low,
      close: bar.close,
    };
    if (!look.colorOnPreviousClose) return point;
    const up = barRises(bar, previous, true);
    const c = look.colors;
    const body = up ? c.up : c.down;
    return {
      ...point,
      color:
        look.bodyVisible || this.config?.chartType === 'bars'
          ? body
          : TRANSPARENT,
      wickColor: up ? c.wickUp : c.wickDown,
      borderColor: up ? c.borderUp : c.borderDown,
    };
  }

  /**
   * Converts a bar to a volume histogram point colored by bar direction.
   * @param bar Bar.
   * @return LWC histogram point.
   */
  private toVolumePoint(bar: ChartBar) {
    return {
      time: toTime(bar.timeMs),
      value: bar.volume,
      color: withAlpha(
        bar.close >= bar.open ? this.look().colors.up : this.look().colors.down,
        0.32
      ),
    };
  }

  /** Pushes all bars (as Heikin Ashi when selected) and the auxiliary data. */
  private renderData(): void {
    if (!this.series || !this.config) return;
    const display =
      this.config.chartType === 'heikin_ashi'
        ? toHeikinAshi(this.bars)
        : this.bars;
    this.series.setData(
      display.map((bar, i) => this.toSeriesPoint(bar, display[i - 1] ?? null))
    );
    this.renderAuxData();
  }

  /**
   * Adds or replaces an overlay layer.
   * @param layer Layer.
   */
  setOverlayLayer(layer: OverlayLayer): void {
    this.removeNativeLines(layer.layerId);
    this.layers.set(layer.layerId, layer);
    this.applyNativeLayer(layer);
    this.refreshMarkers();
    this.invalidate();
  }

  /**
   * Removes an overlay layer.
   * @param layerId Layer id.
   */
  removeOverlayLayer(layerId: string): void {
    this.removeNativeLines(layerId);
    this.layers.delete(layerId);
    this.refreshMarkers();
    this.invalidate();
  }

  /**
   * Removes native price lines belonging to a layer.
   * @param layerId Layer id.
   */
  private removeNativeLines(layerId: string): void {
    for (const [key, line] of [...this.nativeLines]) {
      if (key.startsWith(`${layerId}\u0000`)) {
        this.series?.removePriceLine(line);
        this.nativeLines.delete(key);
      }
    }
  }

  /**
   * Creates native price lines for the layer's full-width lines, which get
   * axis labels; rays (`fromMs` set) are painted by `paintOverlays`.
   * @param layer Layer.
   */
  private applyNativeLayer(layer: OverlayLayer): void {
    if (!this.series || !layer.visible) return;
    for (const model of layer.models) {
      if (model.kind !== 'price-line' || model.fromMs !== undefined) continue;
      const line = this.series.createPriceLine(this.priceLineOptions(model));
      this.nativeLines.set(`${layer.layerId}\u0000${model.id}`, line);
    }
  }

  /**
   * Builds native price line options.
   * @param model Price line model.
   * @return LWC options.
   */
  private priceLineOptions(model: PriceLineOverlay) {
    return {
      // Display only: the decimal string stays the source of truth.
      price: Number(model.price),
      color: model.color ?? toneColor(this.theme, model.tone),
      lineWidth: model.lineWidth ?? 1,
      lineStyle: model.pending
        ? LineStyle.Dashed
        : lineStyleOf(model.lineStyle),
      axisLabelVisible: true,
      // A tagged line shows its label in its DOM tag instead.
      title: hasTag(model)
        ? ''
        : model.pending
          ? `${model.label} · pending`
          : model.label,
    };
  }

  /**
   * Recomputes markers from all visible layers, sorted by time as the
   * markers plugin requires.
   */
  private refreshMarkers(): void {
    if (!this.markers) return;
    const snap = (timeMs: number) => this.index.snap(timeMs);
    const markers = [...this.layers.values()]
      .filter(layer => layer.visible)
      .flatMap(layer => layer.models)
      .filter((model): model is MarkerOverlay => model.kind === 'marker')
      .map(model => toLwcMarker(model, this.theme, snap))
      .sort((a, b) => Number(a.time) - Number(b.time));
    this.markers.setMarkers(markers);
  }

  /**
   * Adds a canvas layer.
   * @param layer Layer.
   * @return Disposer.
   */
  addCanvasLayer(layer: CanvasLayer): Disposer {
    this.canvasLayers.set(layer.id, layer);
    this.invalidate();
    return () => {
      this.canvasLayers.delete(layer.id);
      this.invalidate();
    };
  }

  /** Requests a repaint. */
  invalidate(): void {
    this.primitive?.update();
    this.countdownPrimitive?.update();
    for (const study of this.studies.values()) {
      study.primitive?.update();
    }
  }

  /**
   * Paints overlay boxes and rays, then the canvas layers in `zIndex` order;
   * or, below the series, the background canvas layers.
   * @param ctx Context in CSS pixels.
   * @param behind Whether this is the pass below the price series.
   */
  private paint(ctx: CanvasRenderingContext2D, behind: boolean): void {
    const transform = this.transform();
    if (!transform) return;
    if (!behind) {
      paintOverlays(ctx, [...this.layers.values()], transform, this.theme);
      this.syncTags(transform);
    }
    const layers = [...this.canvasLayers.values()]
      .filter(layer => (layer.behind === true) === behind)
      .sort((a, b) => a.zIndex - b.zIndex);
    for (const layer of layers) {
      ctx.save();
      try {
        layer.draw(ctx, transform);
      } catch {
        // A faulty tool must not break chart rendering.
      }
      ctx.restore();
    }
  }

  /**
   * Moves the DOM tags to their lines (a dragged line's tag follows it).
   * @param transform Transform of this frame.
   */
  private syncTags(transform: CoordinateTransform): void {
    if (!this.tags) return;
    const drag = this.drag;
    const specs = tagSpecs(
      this.layers.values(),
      price => transform.priceToY(price),
      (layer, index) => {
        const model = layer.models[index];
        return model?.kind === 'price-line'
          ? (model.color ?? toneColor(this.theme, model.tone))
          : this.theme.text;
      },
      drag
        ? {key: `${drag.layerId}\u0000${drag.modelId}`, price: drag.price}
        : null
    );
    this.tags.sync(
      specs,
      {
        left: transform.left ?? 0,
        width: transform.width,
        height: transform.height,
      },
      this.theme.fontFamily
    );
  }

  /**
   * Returns current transforms.
   * @return Transform, or null before `mount` and `setSeries`.
   */
  transform(): CoordinateTransform | null {
    const chart = this.chart;
    const series = this.series;
    const container = this.container;
    if (!chart || !series || !container) return null;
    const timeScale = chart.timeScale();
    const index = this.index;
    const width = Math.max(0, timeScale.width());
    // Before the first layout the pane reports 0; estimate the price pane
    // as the container minus the time axis until then.
    const paneHeight = chart.paneSize(0).height;
    const height = Math.max(
      0,
      paneHeight > 0 ? paneHeight : container.clientHeight - timeScale.height()
    );
    return {
      width,
      height,
      left: this.leftScaleWidth(),
      isLog: () =>
        series.priceScale().options().mode === PriceScaleMode.Logarithmic,
      timeToX: timeMs => {
        const logical = index.toLogical(timeMs);
        if (logical === null) return null;
        // `Logical` is the library's branded number for the same index.
        return logicalToX(logical, whole =>
          timeScale.logicalToCoordinate(whole as Logical)
        );
      },
      xToTime: x => {
        const logical = timeScale.coordinateToLogical(x);
        return logical === null ? null : index.toTime(logical);
      },
      priceToY: price => series.priceToCoordinate(price),
      // Below the price pane (volume and study panes) there is no price.
      yToPrice: y => (y < 0 || y > height ? null : series.coordinateToPrice(y)),
    };
  }

  /**
   * Subscribes to an event.
   * @param event Event name.
   * @param handler Called with the event payload.
   * @return Disposer that unsubscribes the handler.
   */
  on<E extends ChartEventName>(
    event: E,
    handler: (payload: ChartEventMap[E]) => void
  ): Disposer {
    let set = this.handlers.get(event);
    if (!set) {
      set = new Set();
      this.handlers.set(event, set);
    }
    // One map holds handlers of every payload type; `emit` only calls a
    // handler with the payload of the event it was registered for.
    const typed = handler as (payload: never) => void;
    set.add(typed);
    return () => {
      set?.delete(typed);
    };
  }

  /**
   * Emits an event; a throwing handler does not stop the others.
   * @param event Event name.
   * @param payload Payload.
   */
  private emit<E extends ChartEventName>(
    event: E,
    payload: ChartEventMap[E]
  ): void {
    for (const handler of [...(this.handlers.get(event) ?? [])]) {
      try {
        (handler as (value: ChartEventMap[E]) => void)(payload);
      } catch {
        // Listener errors are isolated.
      }
    }
  }

  /**
   * Handles LWC crosshair moves; moves made by `setCrosshair` are not
   * re-emitted.
   * @param param LWC mouse params.
   */
  private handleCrosshair(param: MouseEventParams<Time>): void {
    if (this.suppressCrosshair) return;
    if (!param.point || param.time === undefined) {
      if (!this.lastCrosshairNull) {
        this.lastCrosshairNull = true;
        this.emit('crosshairMove', null);
      }
      return;
    }
    // Only moves caused by the user's pointer carry a DOM source event.
    if (param.sourceEvent === undefined) return;
    // The user's own crosshair shows its price line again.
    this.showHorzLine();
    this.lastCrosshairNull = false;
    const inPricePane = param.paneIndex === undefined || param.paneIndex === 0;
    const price = inPricePane
      ? (this.series?.coordinateToPrice(param.point.y) ?? null)
      : null;
    this.emit('crosshairMove', {
      x: param.point.x,
      y: param.point.y,
      timeMs: Number(param.time) * 1000,
      price,
    });
  }

  /**
   * Builds a pointer event from a DOM event, in plot-area coordinates.
   * @param event DOM pointer event.
   * @param button Button to report instead of `event.button` (2 for the
   *     context menu).
   * @return Chart pointer event.
   */
  private pointerEvent(
    event: PointerEvent,
    button?: number
  ): ChartPointerEvent {
    const rect = this.container?.getBoundingClientRect();
    const x = event.clientX - (rect?.left ?? 0) - this.leftScaleWidth();
    const y = event.clientY - (rect?.top ?? 0);
    const transform = this.transform();
    return {
      x,
      y,
      timeMs: transform?.xToTime(x) ?? null,
      price: transform?.yToPrice(y) ?? null,
      button: button ?? event.button,
      shiftKey: event.shiftKey,
      modKey: event.ctrlKey || event.metaKey,
      altKey: event.altKey,
      preventDefault: () => {
        event.preventDefault();
        if (this.interactive) this.applyInteractive(false);
      },
    };
  }

  /**
   * Returns the width of the left (comparison) price axis, which offsets
   * the plot area inside the container.
   * @return Width in CSS pixels (0 when hidden).
   */
  private leftScaleWidth(): number {
    if (!this.chart) return 0;
    try {
      const left = this.chart.priceScale('left');
      if (!left.options().visible) return 0;
      return left.width();
    } catch {
      return 0;
    }
  }

  /**
   * Routes pointer events. A primary press on a draggable price line starts
   * a drag instead of a `pointerDown`; moves then move the line, and the
   * release emits `overlayDragEnd` instead of `pointerUp`. Otherwise a
   * primary release within CLICK_SLOP_PX of its press also emits `click`.
   * @param kind Event kind.
   * @param raw DOM event.
   */
  private handlePointer(
    kind: 'pointerDown' | 'pointerMove' | 'pointerUp',
    raw: Event
  ): void {
    // Registered only for pointerdown, pointermove and pointerup.
    const event = raw as PointerEvent;
    const payload = this.pointerEvent(event);
    if (kind === 'pointerDown') {
      const hit = tagHit(event.target);
      // A tag button handles its own click; it is not a chart press.
      if (hit?.actionId) {
        this.press = null;
        return;
      }
      this.press = {x: payload.x, y: payload.y, moved: false};
      if (event.button === 0) {
        const width = this.transform()?.width ?? Infinity;
        const started = hit
          ? this.startTagPress(hit.key)
          : this.startLineDrag(payload.y, payload.x > width);
        // A press on a tag never pans the chart.
        if (started || hit) {
          event.preventDefault();
          return;
        }
      }
    }
    if (kind === 'pointerMove') {
      if (this.press) {
        const dx = Math.abs(payload.x - this.press.x);
        const dy = Math.abs(payload.y - this.press.y);
        if (dx > CLICK_SLOP_PX || dy > CLICK_SLOP_PX) this.press.moved = true;
      }
      if (this.drag && payload.price !== null) {
        if (this.press?.moved) this.drag.moved = true;
        if (this.drag.moved) {
          this.drag.price = payload.price;
          this.drag.line.applyOptions({price: payload.price});
        }
        return;
      }
    }
    if (kind === 'pointerUp') {
      const drag = this.drag;
      if (drag) {
        this.drag = null;
        this.applyInteractive(this.interactive);
        this.press = null;
        if (drag.moved) {
          this.emit('overlayDragEnd', {
            layerId: drag.layerId,
            modelId: drag.modelId,
            price: drag.price,
          });
        } else {
          this.emit('overlayClick', {
            layerId: drag.layerId,
            modelId: drag.modelId,
            onScale: drag.onScale,
          });
        }
        this.invalidate();
        return;
      }
      const clicked = this.press && !this.press.moved && event.button === 0;
      this.press = null;
      this.emit('pointerUp', payload);
      if (!this.interactive || this.isPanLocked()) {
        this.applyInteractive(this.interactive);
      }
      if (clicked) this.emit('click', payload);
      return;
    }
    this.emit(kind, payload);
  }

  /**
   * Returns whether chart pan/zoom is currently locked, e.g. by a tool
   * gesture.
   * @return True when locked.
   */
  private isPanLocked(): boolean {
    return this.chart?.options().handleScroll === false;
  }

  /**
   * Starts a press on the first draggable price line within
   * DRAG_TOLERANCE_PX of `y`, if any, and locks pan/zoom for it. The press
   * becomes a drag once the pointer moves, else a click.
   * @param y Pointer y in CSS pixels.
   * @param onScale Whether the press is on the price scale.
   * @return True when a press started.
   */
  private startLineDrag(y: number, onScale = false): boolean {
    const target = this.lineAt(y, true);
    return target
      ? this.beginDrag(target.layerId, target.modelId, onScale)
      : false;
  }

  /**
   * Starts a press on a tag: a drag of its line when the line is draggable.
   * @param key Tag key, `${layerId}\u0000${modelId}`.
   * @return True when a press of a draggable line started.
   */
  private startTagPress(key: string): boolean {
    const [layerId = '', modelId = ''] = key.split('\u0000');
    const model = this.layers.get(layerId)?.models.find(m => m.id === modelId);
    if (model?.kind !== 'price-line' || !model.draggable) return false;
    return this.beginDrag(layerId, modelId, false);
  }

  /**
   * Begins a press on a draggable line and locks pan/zoom.
   * @param layerId Layer id.
   * @param modelId Model id.
   * @param onScale Whether the press is on the price scale.
   * @return True when the line exists.
   */
  private beginDrag(
    layerId: string,
    modelId: string,
    onScale: boolean
  ): boolean {
    const line = this.nativeLines.get(`${layerId}\u0000${modelId}`);
    const model = this.layers.get(layerId)?.models.find(m => m.id === modelId);
    if (!line || model?.kind !== 'price-line') return false;
    const price = Number(model.price);
    this.drag = {layerId, modelId, line, price, moved: false, onScale};
    this.applyInteractive(false);
    return true;
  }

  /**
   * Returns the full-width price line within DRAG_TOLERANCE_PX of `y`.
   * @param y Pointer y in CSS pixels.
   * @param draggableOnly Whether only draggable lines count; otherwise
   *     draggable or tagged lines do.
   * @return The line's layer and model, or null.
   */
  private lineAt(
    y: number,
    draggableOnly: boolean
  ): {layerId: string; modelId: string} | null {
    if (!this.series) return null;
    for (const layer of this.layers.values()) {
      if (!layer.visible) continue;
      for (const model of layer.models) {
        if (model.kind !== 'price-line' || model.fromMs !== undefined) {
          continue;
        }
        if (!model.draggable && (draggableOnly || !hasTag(model))) continue;
        if (!this.nativeLines.has(`${layer.layerId}\u0000${model.id}`)) {
          continue;
        }
        const lineY = this.series.priceToCoordinate(Number(model.price));
        if (lineY !== null && Math.abs(lineY - y) <= DRAG_TOLERANCE_PX) {
          return {layerId: layer.layerId, modelId: model.id};
        }
      }
    }
    return null;
  }

  /**
   * Returns the line a right-click is on: its tag, else a draggable or
   * tagged line near the pointer.
   * @param target DOM target of the event.
   * @param y Pointer y in CSS pixels.
   * @return The line's layer and model, or null.
   */
  private overlayAt(
    target: EventTarget | null,
    y: number
  ): {layerId: string; modelId: string} | null {
    const hit = tagHit(target);
    if (hit) {
      const [layerId = '', modelId = ''] = hit.key.split('\u0000');
      return {layerId, modelId};
    }
    return this.lineAt(y, false);
  }

  /**
   * Shows a synchronized crosshair without re-emitting it.
   * @param point Time (UTC ms, snapped to its bar) and display price, or
   *     null to hide.
   */
  setCrosshair(point: {timeMs: number; price: number | null} | null): void {
    if (!this.chart || !this.series) return;
    this.suppressCrosshair = true;
    try {
      if (point === null) {
        this.showHorzLine();
        this.chart.clearCrosshairPosition();
      } else {
        const snapped = this.index.snap(point.timeMs);
        if (snapped !== null) {
          // Another symbol's price means nothing here: show the time only.
          if (point.price === null) this.hideHorzLine();
          else this.showHorzLine();
          const price =
            point.price ??
            this.bars.find(bar => bar.timeMs === snapped)?.close ??
            this.bars.at(-1)?.close ??
            0;
          this.chart.setCrosshairPosition(price, toTime(snapped), this.series);
        }
      }
    } finally {
      this.suppressCrosshair = false;
    }
  }

  /** Hides the crosshair's price line and label, remembering their state. */
  private hideHorzLine(): void {
    if (!this.chart || this.hiddenHorzLine) return;
    const {visible, labelVisible} = this.chart.options().crosshair.horzLine;
    this.hiddenHorzLine = {visible, labelVisible};
    // Browser tests read whether a synced crosshair shows a price.
    if (this.container) this.container.dataset.crosshairPrice = 'hidden';
    this.chart.applyOptions({
      crosshair: {horzLine: {visible: false, labelVisible: false}},
    });
  }

  /** Restores the crosshair's price line hidden by `hideHorzLine`. */
  private showHorzLine(): void {
    if (this.container) this.container.dataset.crosshairPrice = 'shown';
    if (!this.chart || !this.hiddenHorzLine) return;
    const shown = this.hiddenHorzLine;
    this.hiddenHorzLine = null;
    this.chart.applyOptions({crosshair: {horzLine: shown}});
  }

  /**
   * Converts an LWC logical range to a time range.
   * @param range Logical range (fractional bar indices).
   * @return Time range, or null when there are no bars.
   */
  private logicalToRange(range: LogicalRange): TimeRange | null {
    const from = this.index.toTime(range.from);
    const to = this.index.toTime(range.to);
    return from === null || to === null ? null : {fromMs: from, toMs: to};
  }

  /**
   * Finds a usable price range while the chart has not calculated its scale.
   * @return Numeric low and high of loaded bars, or null before data arrives.
   */
  private dataPriceRange(): {from: number; to: number} | null {
    if (this.bars.length === 0) return null;
    let low = Number.POSITIVE_INFINITY;
    let high = Number.NEGATIVE_INFINITY;
    for (const bar of this.bars) {
      low = Math.min(low, bar.low);
      high = Math.max(high, bar.high);
    }
    if (!Number.isFinite(low) || !Number.isFinite(high)) return null;
    const padding = Math.max(
      (high - low) * 0.05,
      Math.abs(high) * 0.001,
      0.001
    );
    return {from: low - padding, to: high + padding};
  }

  /**
   * Sets the visible range.
   * @param range Time range; ignored while there are no bars.
   */
  setVisibleRange(range: TimeRange): void {
    const from = this.index.toLogical(range.fromMs);
    const to = this.index.toLogical(range.toMs);
    if (from === null || to === null) return;
    this.chart?.timeScale().setVisibleLogicalRange({from, to});
  }

  /** Fits all bars. */
  fitContent(): void {
    this.chart?.timeScale().fitContent();
  }

  /**
   * Moves the visible logical range by whole bars.
   * @param bars Bars to move; positive shows later bars.
   */
  scrollByBars(bars: number): void {
    const scale = this.chart?.timeScale();
    const range = scale?.getVisibleLogicalRange();
    if (!scale || !range || !Number.isFinite(bars) || bars === 0) return;
    scale.setVisibleLogicalRange({
      from: range.from + bars,
      to: range.to + bars,
    });
  }

  /**
   * Returns whether the right price axis scales itself.
   * @return True while automatic scaling is on (also before mount).
   */
  autoScale(): boolean {
    return (
      this.chart?.priceScale(this.mainScaleId()).options().autoScale ?? true
    );
  }

  /**
   * Turns automatic scaling of the right price axis on or off.
   * @param enabled Whether the axis fits the visible bars.
   */
  setAutoScale(enabled: boolean): void {
    this.chart
      ?.priceScale(this.mainScaleId())
      .applyOptions({autoScale: enabled});
    this.lastAutoScale = enabled;
  }

  /**
   * Enables or disables pan/zoom.
   * @param enabled Whether interaction is enabled.
   */
  setInteractive(enabled: boolean): void {
    this.interactive = enabled;
    this.applyInteractive(enabled);
  }

  /**
   * Turns the library's pan (scroll) and zoom (scale) handling on or off,
   * without changing the state requested through `setInteractive`.
   * @param enabled Whether pan/zoom is enabled.
   */
  private applyInteractive(enabled: boolean): void {
    this.chart?.applyOptions({handleScroll: enabled, handleScale: enabled});
  }

  /**
   * Serializes view state.
   * @return State.
   */
  serialize(): ChartViewState {
    const range = this.chart?.timeScale().getVisibleLogicalRange();
    return {visibleRange: range ? this.logicalToRange(range) : null};
  }

  /**
   * Restores view state.
   * @param state State.
   */
  restore(state: ChartViewState): void {
    if (state.visibleRange) this.setVisibleRange(state.visibleRange);
  }

  /**
   * Takes a PNG screenshot.
   * @return Data URL, or null before mount or when the canvas cannot be read.
   */
  screenshot(): string | null {
    try {
      return this.chart?.takeScreenshot().toDataURL('image/png') ?? null;
    } catch {
      return null;
    }
  }

  /** Releases all resources. */
  destroy(): void {
    for (const cleanup of this.cleanups.splice(0).reverse()) {
      try {
        cleanup();
      } catch {
        // Continue releasing the rest.
      }
    }
    this.handlers.clear();
    this.watermark?.detach();
    this.watermark = null;
    this.countdownPrimitive = null;
    this.layers.clear();
    this.nativeLines.clear();
    this.canvasLayers.clear();
    this.markers = null;
    this.primitive = null;
    this.volumePrimitive = null;
    this.studies.clear();
    this.compareSeries.clear();
    this.compareSpecs = [];
    this.chart?.remove();
    this.chart = null;
    this.series = null;
    this.volume = null;
    this.container = null;
  }

  /**
   * Returns the number of active listeners (leak diagnostics).
   * @return Count of port listeners plus tracked DOM/LWC cleanups.
   */
  listenerCount(): number {
    return (
      [...this.handlers.values()].reduce((sum, set) => sum + set.size, 0) +
      this.cleanups.length
    );
  }
}

/**
 * Creates a Lightweight Charts port.
 * @return New chart port.
 */
export function createLwcChartPort(): LwcChartPort {
  return new LwcChartPort();
}
