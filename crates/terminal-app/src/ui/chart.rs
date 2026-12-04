// SPDX-License-Identifier: AGPL-3.0-only
//! The chart engine: loaded bars, history paging over `/v1/candles`, live
//! updates from `/v1/stream/market`, the viewport, drawings and the Canvas
//! 2D renderer. It lives in a thread-local because the browser runs it on
//! one thread and its DOM handles are not `Send`; the Leptos shell talks to
//! it through the functions of this module.

use super::Shell;
use super::net::{fetch_text, now_ms, stream_url};
use crate::drawings::{DrawingSession, PointerResult, SceneItem};
use crate::market::{
    BarStore, Candle, StreamEvent, candles_query, parse_batch, parse_stream, subscribe_message,
};
use crate::studies::{StudySeries, compute, to_bars};
use crate::timeframe::{self, Timeframe};
use crate::viewport::{
    Frame, PRICE_SCALE_W, PlotMark, View, build_frame, display_bars, format_timestamp, format_value,
};
use crate::workspace::{ChartSettings, ChartStyle};
use joseph_chart_core::{Bar, PriceStyle};
use joseph_drawing_core::geometry::{Align, Primitive, Role};
use joseph_drawing_core::{LineStyle, Point, Tool};
use leptos::prelude::*;
use leptos::task::spawn_local;
use std::cell::RefCell;
use std::f64::consts::TAU;
use std::time::Duration;
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;
use web_sys::{
    CanvasRenderingContext2d, HtmlCanvasElement, MessageEvent, PointerEvent, WebSocket, WheelEvent,
};

/// The live chart.
struct Engine {
    /// Shell signals the engine reports to.
    shell: Shell,
    /// The canvas painted on.
    canvas: HtmlCanvasElement,
    /// What the chart shows.
    settings: Option<ChartSettings>,
    /// Interval of the loaded series.
    timeframe: Timeframe,
    /// Loaded bars.
    store: BarStore,
    /// Loaded bars in order.
    bars: Vec<Candle>,
    /// Bars in the chart style.
    display: Vec<Bar>,
    /// Computed studies.
    studies: Vec<StudySeries>,
    /// Visible window.
    view: View,
    /// The last painted frame.
    frame: Option<Frame>,
    /// Drawings and their pointer state.
    drawings: DrawingSession,
    /// Pointer position for the crosshair.
    pointer: Option<(f64, f64)>,
    /// X of the previous move while panning.
    pan_from: Option<f64>,
    /// Incremented on every series change; stale responses compare it.
    generation: u64,
    /// The market stream.
    socket: Option<WebSocket>,
    /// Callbacks owned for the socket's lifetime.
    callbacks: Vec<Closure<dyn FnMut(JsValue)>>,
    /// Sequence of the last stream envelope, for resuming.
    last_sequence: Option<i64>,
    /// Whether an older history page is being fetched.
    paging: bool,
    /// Whether a paint is scheduled.
    paint_queued: bool,
}

thread_local! {
    /// The single chart engine of the page.
    static ENGINE: RefCell<Option<Engine>> = const { RefCell::new(None) };
}

/// Runs `f` on the engine, or does nothing before mount or while it is
/// already borrowed.
fn with<R>(f: impl FnOnce(&mut Engine) -> R) -> Option<R> {
    ENGINE.with(|cell| cell.try_borrow_mut().ok()?.as_mut().map(f))
}

/// Mounts the engine on `canvas`, reporting to `shell`, and repaints when
/// the canvas resizes.
pub fn mount(canvas: HtmlCanvasElement, shell: Shell) {
    let observed = canvas.clone();
    ENGINE.with(|cell| {
        *cell.borrow_mut() = Some(Engine {
            shell,
            canvas,
            settings: None,
            timeframe: timeframe::ALL[5],
            store: BarStore::new(),
            bars: Vec::new(),
            display: Vec::new(),
            studies: Vec::new(),
            view: View::default(),
            frame: None,
            drawings: DrawingSession::default(),
            pointer: None,
            pan_from: None,
            generation: 0,
            socket: None,
            callbacks: Vec::new(),
            last_sequence: None,
            paging: false,
            paint_queued: false,
        });
    });
    let resized = Closure::<dyn FnMut(JsValue)>::new(|_| {
        with(Engine::schedule_paint);
    });
    if let Ok(observer) = web_sys::ResizeObserver::new(resized.as_ref().unchecked_ref()) {
        observer.observe(&observed);
    }
    resized.forget();
}

/// Shows `settings`: reloads history and the stream for a new instrument
/// or interval, otherwise restyles or recomputes studies.
pub fn configure(settings: ChartSettings) {
    with(|engine| {
        let previous = engine.settings.replace(settings.clone());
        let reload = previous.as_ref().is_none_or(|p| {
            p.instrument_id != settings.instrument_id || p.timeframe != settings.timeframe
        });
        if reload {
            engine.reset_series();
            let generation = engine.generation;
            spawn_local(load_latest(generation));
            engine.connect();
            return;
        }
        let previous = previous.unwrap_or_default();
        if previous.style != settings.style {
            engine.recompute_display();
        }
        if previous.studies != settings.studies {
            engine.recompute_studies();
        }
        engine.schedule_paint();
    });
}

/// A chart command from a shortcut or button.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ChartCommand {
    /// Undo the last drawing change.
    Undo,
    /// Redo the last undone drawing change.
    Redo,
    /// Show the latest bars at the default spacing.
    ResetView,
    /// Hide or show the drawings.
    ToggleDrawings,
    /// Esc on the chart.
    Cancel,
    /// Delete the selected drawings.
    Delete,
    /// Pan by bars.
    Pan(f64),
    /// Pick a drawing tool, `None` for the cursor.
    Tool(Option<Tool>),
}

/// Runs `command` on the chart.
pub fn run(command: ChartCommand) {
    with(|engine| {
        let now = now_ms();
        let interval = engine.timeframe.ms;
        match command {
            ChartCommand::Undo => {
                engine.drawings.undo();
            }
            ChartCommand::Redo => {
                engine.drawings.redo();
            }
            ChartCommand::ResetView => {
                if let Some(last) = engine.bars.last() {
                    engine.view.reset(last.start_ms, interval);
                }
            }
            ChartCommand::ToggleDrawings => engine.drawings.hidden = !engine.drawings.hidden,
            ChartCommand::Cancel => {
                engine.drawings.cancel();
            }
            ChartCommand::Delete => {
                engine.drawings.delete_selected(now);
            }
            ChartCommand::Pan(bars) => engine.view.pan_bars(bars, interval),
            ChartCommand::Tool(tool) => engine.drawings.select_tool(tool),
        }
        engine.sync_shell();
        engine.schedule_paint();
    });
}

/// Returns the pointer position of `event` on the canvas in CSS pixels.
fn position(event: &web_sys::MouseEvent) -> (f64, f64) {
    (f64::from(event.offset_x()), f64::from(event.offset_y()))
}

/// Handles a press on the canvas.
pub fn pointer_down(event: &PointerEvent) {
    if event.button() != 0 {
        return;
    }
    let (x, y) = position(event);
    with(|engine| {
        let _ = engine.canvas.set_pointer_capture(event.pointer_id());
        let in_plot = engine
            .frame
            .as_ref()
            .is_some_and(|f| f.layout.plot.contains(x, y));
        let viewport = engine.frame.as_ref().and_then(|f| f.viewport.clone());
        let handled = match (&viewport, in_plot) {
            (Some(vp), true) => engine.drawings.pointer_down(vp, Point::new(x, y), now_ms()),
            _ => PointerResult::Ignored,
        };
        if handled == PointerResult::Ignored && engine.drawings.tool().is_none() {
            engine.pan_from = Some(x);
        }
        engine.sync_shell();
        engine.schedule_paint();
    });
}

/// Handles pointer movement over the canvas.
pub fn pointer_move(event: &PointerEvent) {
    let (x, y) = position(event);
    with(|engine| {
        engine.pointer = Some((x, y));
        let interval = engine.timeframe.ms;
        if let Some(from) = engine.pan_from {
            engine.view.pan(x - from, interval);
            engine.pan_from = Some(x);
        } else if let Some(viewport) = engine.frame.as_ref().and_then(|f| f.viewport.clone()) {
            engine
                .drawings
                .pointer_move(&viewport, Point::new(x, y), now_ms());
        }
        engine.schedule_paint();
    });
}

/// Handles a release over the canvas.
pub fn pointer_up(event: &PointerEvent) {
    let (x, y) = position(event);
    with(|engine| {
        engine.pan_from = None;
        let plot_w = engine.plot_width();
        let interval = engine.timeframe.ms;
        if let Some(viewport) = engine.frame.as_ref().and_then(|f| f.viewport.clone())
            && let PointerResult::ZoomTo { from_ms, to_ms } =
                engine
                    .drawings
                    .pointer_up(&viewport, Point::new(x, y), now_ms())
        {
            engine.view.zoom_to(from_ms, to_ms, plot_w, interval);
        }
        engine.sync_shell();
        engine.schedule_paint();
    });
}

/// Hides the crosshair when the pointer leaves the canvas.
pub fn pointer_leave() {
    with(|engine| {
        engine.pointer = None;
        engine.shell.legend.set(String::new());
        engine.schedule_paint();
    });
}

/// Finishes a multi-click drawing.
pub fn double_click() {
    with(|engine| {
        engine.drawings.double_click(now_ms());
        engine.sync_shell();
        engine.schedule_paint();
    });
}

/// Zooms around the pointer, or pans for horizontal and Shift wheels.
pub fn wheel(event: &WheelEvent) {
    event.prevent_default();
    let (x, _) = position(event);
    with(|engine| {
        let interval = engine.timeframe.ms;
        let plot_w = engine.plot_width();
        let (dx, dy) = (event.delta_x(), event.delta_y());
        if event.shift_key() || dx.abs() > dy.abs() {
            engine
                .view
                .pan(-(if dx != 0.0 { dx } else { dy }), interval);
        } else {
            engine
                .view
                .zoom((-dy * 0.002).exp(), x.min(plot_w), plot_w, interval);
        }
        engine.schedule_paint();
    });
}

/// Loads the newest history page of series `generation`.
async fn load_latest(generation: u64) {
    let Some(url) = with(|e| {
        let settings = e.settings.as_ref()?;
        Some(candles_query(
            &settings.instrument_id,
            &settings.timeframe,
            None,
        ))
    })
    .flatten() else {
        return;
    };
    let result = fetch_text(&url).await;
    with(|engine| {
        if engine.generation != generation {
            return;
        }
        match result.and_then(|text| parse_batch(&text).map_err(|err| err.to_string())) {
            Ok(batch) => {
                let first_load = engine.store.is_empty();
                for candle in &batch.candles {
                    engine.store.accept(*candle);
                }
                engine.refresh_bars();
                if first_load && let Some(last) = engine.bars.last() {
                    engine.view.show_latest(last.start_ms, engine.timeframe.ms);
                }
                engine.log(format!(
                    "History {} bars from {}{}",
                    batch.candles.len(),
                    batch.source,
                    if batch.complete { "" } else { " (gaps)" }
                ));
                engine.set_status(if batch.candles.is_empty() {
                    "No history".to_string()
                } else {
                    "History loaded".to_string()
                });
            }
            Err(message) => engine.set_status(message),
        }
        engine.schedule_paint();
    });
}

/// Loads the page of history before `before_ms` for series `generation`.
async fn load_page(generation: u64, url: String) {
    let result = fetch_text(&url).await;
    with(|engine| {
        if engine.generation != generation {
            return;
        }
        engine.paging = false;
        match result.and_then(|text| parse_batch(&text).map_err(|err| err.to_string())) {
            Ok(batch) => {
                let added = engine.store.merge_page(&batch.candles);
                engine.log(format!("Older history {added} bars"));
                if added == 0 && !engine.store.exhausted() {
                    // Nothing new arrived; stop asking for this series.
                    engine.store.merge_page(&[]);
                }
                engine.refresh_bars();
            }
            Err(message) => engine.set_status(message),
        }
        engine.schedule_paint();
    });
}

impl Engine {
    /// Returns the plot width of the canvas.
    fn plot_width(&self) -> f64 {
        (f64::from(self.canvas.client_width()) - PRICE_SCALE_W).max(1.0)
    }

    /// Sets the chart status line.
    fn set_status(&self, status: impl Into<String>) {
        let status = status.into();
        if self.shell.status.get_untracked() != status {
            self.shell.status.set(status);
        }
    }

    /// Appends `line` to the bottom panel's log.
    fn log(&self, line: String) {
        self.shell.log.update(|log| {
            log.push(line);
            if log.len() > 200 {
                log.remove(0);
            }
        });
    }

    /// Clears the series for new settings and closes the stream.
    fn reset_series(&mut self) {
        self.generation += 1;
        self.close_socket();
        let Some(settings) = self.settings.clone() else {
            return;
        };
        self.timeframe = timeframe::by_token(&settings.timeframe).unwrap_or(timeframe::ALL[5]);
        self.store = BarStore::new();
        self.bars.clear();
        self.display.clear();
        self.studies.clear();
        self.view = View::default();
        self.frame = None;
        self.last_sequence = None;
        self.paging = false;
        self.drawings.set_instrument(&settings.instrument_id);
        self.set_status("Loading history");
        self.sync_shell();
        self.schedule_paint();
    }

    /// Rebuilds the ordered bars, their display form and the studies.
    fn refresh_bars(&mut self) {
        self.bars = self.store.to_vec();
        self.recompute_display();
        self.recompute_studies();
    }

    /// Rebuilds the display bars in the chart style.
    fn recompute_display(&mut self) {
        let style = match self.settings.as_ref().map(|s| s.style) {
            Some(ChartStyle::HeikinAshi) => PriceStyle::HeikinAshi,
            _ => PriceStyle::Candles,
        };
        self.display = display_bars(&self.bars, style);
    }

    /// Recomputes every study on the loaded bars.
    fn recompute_studies(&mut self) {
        let Some(settings) = self.settings.as_ref() else {
            return;
        };
        let bars = to_bars(&self.bars);
        let mut studies = Vec::new();
        for study in &settings.studies {
            match compute(study.key, &study.id, &bars, self.timeframe.ms) {
                Ok(series) => studies.push(series),
                Err(message) => self.log(message),
            }
        }
        self.studies = studies;
    }

    /// Opens the market stream for the current series.
    fn connect(&mut self) {
        let Some(settings) = self.settings.clone() else {
            return;
        };
        let Ok(socket) = WebSocket::new(&stream_url()) else {
            self.set_status("Stream unavailable");
            return;
        };
        let generation = self.generation;
        let subscribe = subscribe_message(
            &settings.instrument_id,
            &settings.timeframe,
            self.last_sequence,
        );
        let opened = socket.clone();
        let on_open = Closure::<dyn FnMut(JsValue)>::new(move |_| {
            let _ = opened.send_with_str(&subscribe);
        });
        let on_message = Closure::<dyn FnMut(JsValue)>::new(move |event: JsValue| {
            if let Some(text) = event
                .dyn_ref::<MessageEvent>()
                .and_then(|m| m.data().as_string())
            {
                on_stream(generation, &text);
            }
        });
        let on_close = Closure::<dyn FnMut(JsValue)>::new(move |_| {
            with(|engine| {
                if engine.generation == generation {
                    engine.set_status("Stream disconnected, reconnecting");
                }
            });
            set_timeout(
                move || {
                    with(|engine| {
                        if engine.generation == generation {
                            engine.connect();
                        }
                    });
                },
                Duration::from_secs(1),
            );
        });
        socket.set_onopen(Some(on_open.as_ref().unchecked_ref()));
        socket.set_onmessage(Some(on_message.as_ref().unchecked_ref()));
        socket.set_onclose(Some(on_close.as_ref().unchecked_ref()));
        self.callbacks = vec![on_open, on_message, on_close];
        self.socket = Some(socket);
    }

    /// Closes the market stream without reconnecting.
    fn close_socket(&mut self) {
        if let Some(socket) = self.socket.take() {
            socket.set_onopen(None);
            socket.set_onmessage(None);
            socket.set_onclose(None);
            let _ = socket.close();
        }
        self.callbacks.clear();
    }

    /// Updates the shell's view of the drawings.
    fn sync_shell(&self) {
        let shell = self.shell;
        let tool = self.drawings.tool();
        if shell.tool.get_untracked() != tool {
            shell.tool.set(tool);
        }
        let document = self.drawings.document();
        let history = (document.can_undo(), document.can_redo());
        if shell.history.get_untracked() != history {
            shell.history.set(history);
        }
        let objects: Vec<(String, String)> = document
            .objects()
            .iter()
            .map(|object| {
                let title = object
                    .as_drawing()
                    .map(|d| d.tool.title().to_string())
                    .unwrap_or_else(|| "Stored object".into());
                (object.id().to_string(), title)
            })
            .collect();
        if shell.objects.get_untracked() != objects {
            shell.objects.set(objects);
        }
        if shell.hidden.get_untracked() != self.drawings.hidden {
            shell.hidden.set(self.drawings.hidden);
        }
    }

    /// Paints on the next animation frame.
    fn schedule_paint(&mut self) {
        if self.paint_queued {
            return;
        }
        self.paint_queued = true;
        request_animation_frame(|| {
            with(|engine| {
                engine.paint_queued = false;
                engine.paint();
            });
        });
    }

    /// Requests older history when the view nears the oldest bar.
    fn maybe_page(&mut self) {
        let (Some(first), Some(settings)) = (self.bars.first(), self.settings.as_ref()) else {
            return;
        };
        if self.paging
            || self.store.exhausted()
            || !self
                .view
                .wants_history(first.start_ms, self.plot_width(), self.timeframe.ms)
        {
            return;
        }
        self.paging = true;
        let url = candles_query(
            &settings.instrument_id,
            &settings.timeframe,
            Some(first.start_ms),
        );
        spawn_local(load_page(self.generation, url));
    }

    /// Paints the chart and updates its accessible description.
    fn paint(&mut self) {
        let width = f64::from(self.canvas.client_width());
        let height = f64::from(self.canvas.client_height());
        if width <= 0.0 || height <= 0.0 {
            return;
        }
        let ratio = web_sys::window().map_or(1.0, |w| w.device_pixel_ratio());
        let (pw, ph) = (
            (width * ratio).round() as u32,
            (height * ratio).round() as u32,
        );
        if self.canvas.width() != pw || self.canvas.height() != ph {
            self.canvas.set_width(pw);
            self.canvas.set_height(ph);
        }
        let Some(ctx) = self
            .canvas
            .get_context("2d")
            .ok()
            .flatten()
            .and_then(|c| c.dyn_into::<CanvasRenderingContext2d>().ok())
        else {
            return;
        };
        let _ = ctx.set_transform(ratio, 0.0, 0.0, ratio, 0.0, 0.0);
        let interval = self.timeframe.ms;
        let plot_w = width - PRICE_SCALE_W;
        if let (Some(first), Some(last)) = (self.bars.first(), self.bars.last()) {
            if self.view.follow {
                let end = last.start_ms as f64
                    + interval as f64 * (1.0 + crate::viewport::RIGHT_MARGIN_BARS);
                if self.view.end_ms < end {
                    self.view.show_latest(last.start_ms, interval);
                }
            }
            self.view
                .clamp(first.start_ms, last.start_ms, plot_w, interval);
        }
        let theme = Theme::read(&self.canvas);
        let frame = build_frame(
            &self.view,
            width,
            height,
            &self.bars,
            &self.display,
            interval,
            &self.studies,
        );
        let painter = Painter { ctx: &ctx, theme };
        painter.background(width, height);
        if let Some(frame) = &frame {
            painter.frame(frame);
            if let Some(viewport) = &frame.viewport {
                ctx.save();
                ctx.begin_path();
                ctx.rect(0.0, 0.0, frame.layout.plot.w, frame.layout.plot.h);
                ctx.clip();
                for item in self.drawings.scene(viewport) {
                    painter.drawing(&item);
                }
                if let Some((from, to, tool)) = self.drawings.box_drag() {
                    painter.box_drag(from, to, tool, viewport);
                }
                ctx.restore();
            }
            let crosshair = self
                .pointer
                .and_then(|(x, y)| frame.crosshair(x, y, &self.display));
            if let Some(hair) = &crosshair {
                painter.crosshair(
                    frame,
                    hair.x,
                    hair.y,
                    hair.value_label.as_deref(),
                    &hair.time_label,
                );
            }
            let legend = crosshair
                .and_then(|hair| hair.bar)
                .or_else(|| self.bars.len().checked_sub(1))
                .and_then(|index| self.bars.get(index))
                .map(|bar| {
                    let digits = crate::viewport::decimals_for(frame.price_step).max(2);
                    format!(
                        "{}  O {}  H {}  L {}  C {}",
                        format_timestamp(bar.start_ms, interval),
                        format_value(bar.open, digits),
                        format_value(bar.high, digits),
                        format_value(bar.low, digits),
                        format_value(bar.close, digits)
                    )
                })
                .unwrap_or_default();
            if self.shell.legend.get_untracked() != legend {
                self.shell.legend.set(legend);
            }
        }
        let symbol = self
            .settings
            .as_ref()
            .map(|s| crate::watchlist::symbol(&s.instrument_id).to_string())
            .unwrap_or_default();
        let style = match self.settings.as_ref().map(|s| s.style) {
            Some(ChartStyle::HeikinAshi) => "Heikin-Ashi",
            _ => "candlestick",
        };
        let visible = frame.as_ref().map_or(0, |f| f.visible.len());
        let label = format!(
            "{symbol} {} {style} chart, {} bars loaded, {visible} visible",
            self.timeframe.label,
            self.bars.len()
        );
        let _ = self.canvas.set_attribute("aria-label", &label);
        let _ = self
            .canvas
            .set_attribute("data-end-ms", &format!("{:.0}", self.view.end_ms));
        let _ = self
            .canvas
            .set_attribute("data-spacing", &format!("{:.3}", self.view.spacing));
        let _ = self.canvas.set_attribute(
            "data-first-ms",
            &self.bars.first().map_or(0, |b| b.start_ms).to_string(),
        );
        let _ = self.canvas.set_attribute(
            "data-studies",
            &self
                .studies
                .iter()
                .map(|s| s.id.as_str())
                .collect::<Vec<_>>()
                .join(" "),
        );
        self.frame = frame;
        self.maybe_page();
    }
}

/// Applies the stream frame `text` to series `generation`.
fn on_stream(generation: u64, text: &str) {
    with(|engine| {
        if engine.generation != generation {
            return;
        }
        let Some(settings) = engine.settings.clone() else {
            return;
        };
        match parse_stream(text) {
            StreamEvent::Candle {
                sequence,
                instrument_id,
                timeframe,
                candle,
                live,
            } => {
                if instrument_id != settings.instrument_id || timeframe != settings.timeframe {
                    return;
                }
                engine.last_sequence = Some(sequence);
                if engine.store.accept(candle) {
                    engine.refresh_bars();
                    engine.schedule_paint();
                }
                engine.set_status(if live { "Live" } else { "Backfill received" });
            }
            StreamEvent::SnapshotRequired { resubscribe } => {
                engine.log("Snapshot required; reloading history".into());
                spawn_local(load_latest(generation));
                if resubscribe && let Some(socket) = &engine.socket {
                    let _ = socket.send_with_str(&subscribe_message(
                        &settings.instrument_id,
                        &settings.timeframe,
                        None,
                    ));
                }
            }
            StreamEvent::Error(message) => {
                engine.log(format!("Stream: {message}"));
                engine.set_status(format!("Reconnecting: {message}"));
            }
            StreamEvent::Other => {}
        }
    });
}

/// Chart colors read from the page's CSS custom properties.
struct Theme {
    /// Canvas background.
    bg: String,
    /// Grid lines.
    grid: String,
    /// Scale text.
    text: String,
    /// Crosshair lines.
    crosshair: String,
    /// Rising candles.
    up: String,
    /// Falling candles.
    down: String,
    /// Selection handles and the measure box.
    accent: String,
    /// Pane separators.
    edge: String,
    /// Label backgrounds.
    surface: String,
}

impl Theme {
    /// Reads the theme from `element`'s computed style, with the dark
    /// defaults for missing properties.
    fn read(element: &HtmlCanvasElement) -> Theme {
        let style = web_sys::window().and_then(|w| w.get_computed_style(element).ok().flatten());
        let get = |name: &str, fallback: &str| {
            style
                .as_ref()
                .and_then(|s| s.get_property_value(name).ok())
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
                .unwrap_or_else(|| fallback.to_string())
        };
        Theme {
            bg: get("--chart-bg", "#0a0a0b"),
            grid: get("--chart-grid", "#1c1e21"),
            text: get("--chart-text", "#b4bcbf"),
            crosshair: get("--chart-crosshair", "#797e86"),
            up: get("--bid", "#3cc79a"),
            down: get("--ask", "#f0645a"),
            accent: get("--course", "#e66fd2"),
            edge: get("--fathom-soft", "#2a2d31"),
            surface: get("--swell-strong", "#24272b"),
        }
    }
}

/// Paints frames on a 2D context.
struct Painter<'a> {
    /// The context, already scaled to CSS pixels.
    ctx: &'a CanvasRenderingContext2d,
    /// Colors.
    theme: Theme,
}

/// Font of scale labels.
const SCALE_FONT: &str = "11px system-ui, sans-serif";

impl Painter<'_> {
    /// Fills the canvas background.
    fn background(&self, width: f64, height: f64) {
        self.ctx.set_fill_style_str(&self.theme.bg);
        self.ctx.fill_rect(0.0, 0.0, width, height);
    }

    /// Strokes a horizontal line at `y` from `x0` to `x1`.
    fn hline(&self, y: f64, x0: f64, x1: f64) {
        let y = y.round() + 0.5;
        self.ctx.begin_path();
        self.ctx.move_to(x0, y);
        self.ctx.line_to(x1, y);
        self.ctx.stroke();
    }

    /// Strokes a vertical line at `x` from `y0` to `y1`.
    fn vline(&self, x: f64, y0: f64, y1: f64) {
        let x = x.round() + 0.5;
        self.ctx.begin_path();
        self.ctx.move_to(x, y0);
        self.ctx.line_to(x, y1);
        self.ctx.stroke();
    }

    /// Sets the dash pattern to `segments` pixels.
    fn dash(&self, segments: &[f64]) {
        let array = js_sys::Array::new();
        for s in segments {
            array.push(&JsValue::from_f64(*s));
        }
        let _ = self.ctx.set_line_dash(&array);
    }

    /// Paints the grid, candles, studies and scales of `frame`.
    fn frame(&self, frame: &Frame) {
        let ctx = self.ctx;
        let layout = &frame.layout;
        let plot = layout.plot;
        let body_bottom = layout.time_scale.y;
        ctx.set_line_width(1.0);
        ctx.set_stroke_style_str(&self.theme.grid);
        for tick in &frame.price_ticks {
            self.hline(tick.at, 0.0, plot.w);
        }
        for tick in &frame.time_ticks {
            self.vline(tick.at, 0.0, body_bottom);
        }
        // Candles.
        let half = frame.body_width / 2.0;
        for candle in &frame.candles {
            let color = if candle.up {
                &self.theme.up
            } else {
                &self.theme.down
            };
            ctx.set_fill_style_str(color);
            ctx.set_global_alpha(if candle.is_final { 1.0 } else { 0.75 });
            let wick_x = (candle.x - 0.5).round();
            ctx.fill_rect(
                wick_x,
                candle.high_y,
                1.0,
                (candle.low_y - candle.high_y).max(1.0),
            );
            let top = candle.open_y.min(candle.close_y);
            let h = (candle.open_y - candle.close_y).abs().max(1.0);
            ctx.fill_rect(
                (candle.x - half).round(),
                top,
                (half * 2.0).round().max(1.0),
                h,
            );
        }
        ctx.set_global_alpha(1.0);
        ctx.save();
        ctx.begin_path();
        ctx.rect(0.0, 0.0, plot.w, plot.h);
        ctx.clip();
        for mark in &frame.overlays {
            self.mark(mark);
        }
        ctx.restore();
        // Panes.
        for pane in &frame.panes {
            ctx.set_stroke_style_str(&self.theme.edge);
            self.hline(pane.rect.y - 1.0, 0.0, layout.width);
            ctx.save();
            ctx.begin_path();
            ctx.rect(pane.rect.x, pane.rect.y, pane.rect.w, pane.rect.h);
            ctx.clip();
            ctx.set_stroke_style_str(&self.theme.grid);
            for tick in &pane.ticks {
                self.hline(tick.at, 0.0, plot.w);
            }
            for mark in &pane.marks {
                self.mark(mark);
            }
            ctx.set_font("11px system-ui, sans-serif");
            ctx.set_fill_style_str(&self.theme.text);
            ctx.set_text_align("left");
            ctx.set_text_baseline("top");
            let _ = ctx.fill_text(&pane.title, 8.0, pane.rect.y + 4.0);
            ctx.restore();
        }
        // Scales.
        ctx.set_fill_style_str(&self.theme.bg);
        ctx.fill_rect(plot.w, 0.0, layout.width - plot.w, layout.height);
        ctx.fill_rect(0.0, body_bottom, plot.w, layout.time_scale.h);
        ctx.set_stroke_style_str(&self.theme.edge);
        self.vline(plot.w, 0.0, layout.height);
        self.hline(body_bottom, 0.0, layout.width);
        ctx.set_font(SCALE_FONT);
        ctx.set_fill_style_str(&self.theme.text);
        ctx.set_text_align("left");
        ctx.set_text_baseline("middle");
        for tick in frame
            .price_ticks
            .iter()
            .chain(frame.panes.iter().flat_map(|p| &p.ticks))
        {
            if tick.at > 6.0 && tick.at < body_bottom - 6.0 {
                let _ = ctx.fill_text(&tick.label, plot.w + 6.0, tick.at);
            }
        }
        ctx.set_text_align("center");
        for tick in &frame.time_ticks {
            if tick.at > 20.0 && tick.at < plot.w - 20.0 {
                let _ = ctx.fill_text(
                    &tick.label,
                    tick.at,
                    body_bottom + layout.time_scale.h / 2.0,
                );
            }
        }
        if let Some((y, label, up)) = &frame.last_price
            && *y >= 0.0
            && *y <= plot.h
        {
            let color = if *up {
                &self.theme.up
            } else {
                &self.theme.down
            };
            ctx.set_stroke_style_str(color);
            self.dash(&[2.0, 2.0]);
            self.hline(*y, 0.0, plot.w);
            self.dash(&[]);
            self.tag(plot.w, *y, label, color, "#ffffff");
        }
    }

    /// Paints a filled scale tag with `text` at `y` on the price scale
    /// starting at `x`.
    fn tag(&self, x: f64, y: f64, text: &str, fill: &str, ink: &str) {
        let ctx = self.ctx;
        ctx.set_fill_style_str(fill);
        ctx.fill_rect(x + 1.0, (y - 9.0).round(), PRICE_SCALE_W - 1.0, 18.0);
        ctx.set_fill_style_str(ink);
        ctx.set_font(SCALE_FONT);
        ctx.set_text_align("left");
        ctx.set_text_baseline("middle");
        let _ = ctx.fill_text(text, x + 6.0, y);
    }

    /// Paints one indicator mark.
    fn mark(&self, mark: &PlotMark) {
        let ctx = self.ctx;
        match mark {
            PlotMark::Line { color, width, runs } => {
                ctx.set_stroke_style_str(color);
                ctx.set_line_width(*width);
                ctx.set_line_join("round");
                for run in runs {
                    ctx.begin_path();
                    for (i, (x, y)) in run.iter().enumerate() {
                        if i == 0 {
                            ctx.move_to(*x, *y);
                        } else {
                            ctx.line_to(*x, *y);
                        }
                    }
                    ctx.stroke();
                }
                ctx.set_line_width(1.0);
            }
            PlotMark::Columns {
                width,
                base_y,
                items,
            } => {
                for (x, y, color) in items {
                    ctx.set_fill_style_str(color);
                    let top = y.min(*base_y);
                    ctx.fill_rect(
                        x - width / 2.0,
                        top,
                        width.max(1.0),
                        (y - base_y).abs().max(1.0),
                    );
                }
            }
            PlotMark::Dots { color, points } => {
                ctx.set_fill_style_str(color);
                for (x, y) in points {
                    ctx.begin_path();
                    let _ = ctx.arc(*x, *y, 1.5, 0.0, TAU);
                    ctx.fill();
                }
            }
            PlotMark::Level { color, y } => {
                ctx.set_stroke_style_str(color);
                self.dash(&[4.0, 4.0]);
                self.hline(*y, 0.0, f64::MAX.min(1e5));
                self.dash(&[]);
            }
        }
    }

    /// Paints one drawing with its handles.
    fn drawing(&self, item: &SceneItem) {
        let ctx = self.ctx;
        let style = &item.style;
        let color = style.color.as_str();
        let fill = style
            .fill_color
            .as_ref()
            .map(|c| c.as_str().to_string())
            .unwrap_or_else(|| format!("{}33", &color[..7.min(color.len())]));
        let dash: &[f64] = match style.line_style {
            LineStyle::Solid => &[],
            LineStyle::Dashed => &[6.0, 4.0],
            LineStyle::Dotted => &[2.0, 3.0],
        };
        ctx.set_global_alpha(if item.preview { 0.75 } else { 1.0 });
        for primitive in &item.primitives {
            let width = f64::from(style.line_width);
            let stroke_for = |role: Role| match role {
                Role::Guide => (color.to_string(), 1.0, vec![4.0, 4.0]),
                Role::Highlight => (
                    format!("{}55", &color[..7.min(color.len())]),
                    width * 6.0,
                    vec![],
                ),
                _ => (color.to_string(), width, dash.to_vec()),
            };
            match primitive {
                Primitive::Segment { a, b, role } => {
                    let (stroke, w, d) = stroke_for(*role);
                    ctx.set_stroke_style_str(&stroke);
                    ctx.set_line_width(w);
                    self.dash(&d);
                    ctx.begin_path();
                    ctx.move_to(a.x, a.y);
                    ctx.line_to(b.x, b.y);
                    ctx.stroke();
                }
                Primitive::Polyline {
                    points,
                    closed,
                    role,
                } => {
                    let (stroke, w, d) = stroke_for(*role);
                    ctx.set_stroke_style_str(&stroke);
                    ctx.set_line_width(w);
                    ctx.set_line_join("round");
                    ctx.set_line_cap("round");
                    self.dash(&d);
                    self.path(points, *closed);
                    ctx.stroke();
                }
                Primitive::Area { points, role } => {
                    let area = match role {
                        Role::Target => format!("{}33", &self.theme.up),
                        Role::Stop => format!("{}33", &self.theme.down),
                        _ => fill.clone(),
                    };
                    ctx.set_fill_style_str(&area);
                    if matches!(role, Role::Target | Role::Stop) {
                        ctx.set_global_alpha(0.25);
                        ctx.set_fill_style_str(if *role == Role::Target {
                            &self.theme.up
                        } else {
                            &self.theme.down
                        });
                    }
                    self.path(points, true);
                    ctx.fill();
                    ctx.set_global_alpha(if item.preview { 0.75 } else { 1.0 });
                }
                Primitive::Ellipse {
                    center,
                    rx,
                    ry,
                    filled,
                } => {
                    ctx.begin_path();
                    let _ =
                        ctx.ellipse(center.x, center.y, rx.max(0.5), ry.max(0.5), 0.0, 0.0, TAU);
                    if *filled {
                        ctx.set_fill_style_str(&fill);
                        ctx.fill();
                    }
                    ctx.set_stroke_style_str(color);
                    ctx.set_line_width(width);
                    self.dash(dash);
                    ctx.stroke();
                }
                Primitive::Label {
                    at,
                    text,
                    align,
                    font_px,
                    bubble,
                } => self.label(
                    *at,
                    text,
                    *align,
                    *font_px,
                    *bubble,
                    style.text_color.as_deref().unwrap_or(color),
                ),
                Primitive::Mark { at, up } => {
                    let dir = if *up { 1.0 } else { -1.0 };
                    ctx.set_fill_style_str(color);
                    ctx.begin_path();
                    ctx.move_to(at.x, at.y);
                    ctx.line_to(at.x - 7.0, at.y + dir * 12.0);
                    ctx.line_to(at.x + 7.0, at.y + dir * 12.0);
                    ctx.close_path();
                    ctx.fill();
                }
            }
        }
        self.dash(&[]);
        ctx.set_line_width(1.0);
        ctx.set_global_alpha(1.0);
        for handle in &item.handles {
            ctx.begin_path();
            let _ = ctx.arc(handle.x, handle.y, 4.5, 0.0, TAU);
            ctx.set_fill_style_str(&self.theme.bg);
            ctx.fill();
            ctx.set_stroke_style_str(&self.theme.accent);
            ctx.set_line_width(1.5);
            ctx.stroke();
        }
        ctx.set_line_width(1.0);
    }

    /// Traces `points` as a path, closed when `closed`.
    fn path(&self, points: &[Point], closed: bool) {
        let ctx = self.ctx;
        ctx.begin_path();
        for (i, p) in points.iter().enumerate() {
            if i == 0 {
                ctx.move_to(p.x, p.y);
            } else {
                ctx.line_to(p.x, p.y);
            }
        }
        if closed {
            ctx.close_path();
        }
    }

    /// Paints `text` at `at` with `align`, `font_px` and `ink`, in a bubble
    /// when `bubble`.
    fn label(&self, at: Point, text: &str, align: Align, font_px: f64, bubble: bool, ink: &str) {
        let ctx = self.ctx;
        ctx.set_font(&format!("{font_px}px system-ui, sans-serif"));
        let lines: Vec<&str> = text.lines().collect();
        let width = lines
            .iter()
            .filter_map(|l| ctx.measure_text(l).ok())
            .map(|m| m.width())
            .fold(0.0, f64::max);
        let line_h = font_px * 1.25;
        let height = line_h * lines.len().max(1) as f64;
        let pad = 4.0;
        let (w, h) = (width + 2.0 * pad, height + 2.0 * pad);
        let (left, top) = match align {
            Align::TopLeft => (at.x, at.y),
            Align::Above => (at.x - w / 2.0, at.y - h - pad),
            Align::Below => (at.x - w / 2.0, at.y + pad),
            Align::Right => (at.x + pad, at.y - h / 2.0),
            Align::Center => (at.x - w / 2.0, at.y - h / 2.0),
        };
        if bubble {
            ctx.set_fill_style_str(&self.theme.surface);
            ctx.fill_rect(left, top, w, h);
        }
        ctx.set_fill_style_str(ink);
        ctx.set_text_align("left");
        ctx.set_text_baseline("top");
        for (i, line) in lines.iter().enumerate() {
            let _ = ctx.fill_text(line, left + pad, top + pad + i as f64 * line_h);
        }
    }

    /// Paints the measure or zoom box from `from` to `to` for `tool`.
    fn box_drag(
        &self,
        from: Point,
        to: Point,
        tool: Tool,
        viewport: &joseph_drawing_core::Viewport,
    ) {
        let ctx = self.ctx;
        let (x, y) = (from.x.min(to.x), from.y.min(to.y));
        let (w, h) = ((to.x - from.x).abs(), (to.y - from.y).abs());
        ctx.set_fill_style_str(&self.theme.accent);
        ctx.set_global_alpha(0.12);
        ctx.fill_rect(x, y, w, h);
        ctx.set_global_alpha(1.0);
        ctx.set_stroke_style_str(&self.theme.accent);
        ctx.stroke_rect(x, y, w, h);
        if tool == Tool::Measure
            && let (Some(a), Some(b)) = (viewport.price.price(from.y), viewport.price.price(to.y))
        {
            let bars = ((to.x - from.x) / viewport.time.bar_spacing()).round();
            let change = b - a;
            let percent = if a != 0.0 { change / a * 100.0 } else { 0.0 };
            let text = format!(
                "{} ({}%) · {bars} bars",
                format_value(change, 2),
                format_value(percent, 2)
            );
            self.label(
                Point::new(to.x, to.y),
                &text,
                Align::Below,
                12.0,
                true,
                &self.theme.text,
            );
        }
    }

    /// Paints the crosshair at `x`, `y` with its scale labels.
    fn crosshair(&self, frame: &Frame, x: f64, y: f64, value: Option<&str>, time: &str) {
        let ctx = self.ctx;
        let layout = &frame.layout;
        ctx.set_stroke_style_str(&self.theme.crosshair);
        self.dash(&[4.0, 4.0]);
        self.vline(x, 0.0, layout.time_scale.y);
        self.hline(y, 0.0, layout.plot.w);
        self.dash(&[]);
        if let Some(value) = value {
            self.tag(
                layout.plot.w,
                y,
                value,
                &self.theme.surface,
                &self.theme.text,
            );
        }
        ctx.set_font(SCALE_FONT);
        let w = ctx.measure_text(time).map(|m| m.width()).unwrap_or(80.0) + 12.0;
        let left = (x - w / 2.0).clamp(0.0, (layout.plot.w - w).max(0.0));
        ctx.set_fill_style_str(&self.theme.surface);
        ctx.fill_rect(
            left,
            layout.time_scale.y + 1.0,
            w,
            layout.time_scale.h - 2.0,
        );
        ctx.set_fill_style_str(&self.theme.text);
        ctx.set_text_align("center");
        ctx.set_text_baseline("middle");
        let _ = ctx.fill_text(
            time,
            left + w / 2.0,
            layout.time_scale.y + layout.time_scale.h / 2.0,
        );
    }
}
