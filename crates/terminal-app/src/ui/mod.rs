// SPDX-License-Identifier: AGPL-3.0-only
//! The Leptos shell: workspace tabs, top bar, drawing toolbar, chart,
//! right rail with the watchlist and object tree, bottom panel, dialogs,
//! the market overview and the keyboard dispatcher.

mod chart;
mod net;
mod overview;
mod panels;

use crate::keys::{AppCommand, KeyInput, dispatch, web_keymap};
use crate::studies;
use crate::timeframe;
use crate::watchlist::{SearchHit, Watchlist, merge_hits, parse_search};
use crate::workspace::{WorkspaceAction, Workspaces};
use chart::ChartCommand;
use joseph_drawing_core::Tool;
use joseph_terminal_keymap::{ActionId, FocusContext, Keymap, Platform};
use leptos::prelude::*;
use leptos::task::spawn_local;
use std::time::Duration;
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;
use web_sys::{HtmlElement, KeyboardEvent};

/// The open dialog.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dialog {
    /// No dialog.
    None,
    /// Symbol search.
    Symbol,
    /// The indicator list.
    Indicators,
    /// The interval prompt.
    Interval,
}

/// Bottom panel tabs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BottomTab {
    /// Indicators on the chart.
    Indicators,
    /// Market stream and history log.
    Log,
    /// The keyboard shortcuts in effect.
    Shortcuts,
}

/// Right-side widgets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Widget {
    /// The watchlist.
    Watchlist,
    /// The drawings of the chart.
    Objects,
}

/// Reactive state shared by the shell's components.
#[derive(Clone, Copy)]
pub struct Shell {
    /// Workspace tabs and their charts.
    pub workspaces: RwSignal<Workspaces>,
    /// Whether the market overview replaces the chart.
    pub overview: RwSignal<bool>,
    /// Zoomed overview sector.
    pub sector: RwSignal<Option<String>>,
    /// Drawing tool in use.
    pub tool: RwSignal<Option<Tool>>,
    /// Chart status line.
    pub status: RwSignal<String>,
    /// OHLC legend of the bar under the pointer.
    pub legend: RwSignal<String>,
    /// Open dialog.
    pub dialog: RwSignal<Dialog>,
    /// Dialog search text.
    pub query: RwSignal<String>,
    /// Highlighted dialog row.
    pub selected: RwSignal<usize>,
    /// Symbol search results.
    pub hits: RwSignal<Vec<SearchHit>>,
    /// Watchlist rows.
    pub watchlist: RwSignal<Watchlist>,
    /// Open bottom tab.
    pub bottom: RwSignal<Option<BottomTab>>,
    /// Open right widget.
    pub widget: RwSignal<Option<Widget>>,
    /// Whether undo and redo are possible.
    pub history: RwSignal<(bool, bool)>,
    /// Drawings of the chart as (ID, title).
    pub objects: RwSignal<Vec<(String, String)>>,
    /// Whether drawings are hidden.
    pub hidden: RwSignal<bool>,
    /// A short message shown briefly.
    pub notice: RwSignal<Option<String>>,
    /// Stream and history log lines.
    pub log: RwSignal<Vec<String>>,
}

impl Shell {
    /// Returns a fresh shell state.
    fn new() -> Shell {
        Shell {
            workspaces: RwSignal::new(Workspaces::default()),
            overview: RwSignal::new(false),
            sector: RwSignal::new(None),
            tool: RwSignal::new(None),
            status: RwSignal::new(String::new()),
            legend: RwSignal::new(String::new()),
            dialog: RwSignal::new(Dialog::None),
            query: RwSignal::new(String::new()),
            selected: RwSignal::new(0),
            hits: RwSignal::new(Vec::new()),
            watchlist: RwSignal::new(Watchlist::default()),
            bottom: RwSignal::new(None),
            widget: RwSignal::new(Some(Widget::Watchlist)),
            history: RwSignal::new((false, false)),
            objects: RwSignal::new(Vec::new()),
            hidden: RwSignal::new(false),
            notice: RwSignal::new(None),
            log: RwSignal::new(Vec::new()),
        }
    }

    /// Applies a workspace `action`.
    pub fn workspace(&self, action: WorkspaceAction) {
        self.workspaces.update(|w| {
            w.apply(action);
        });
    }

    /// Shows `message` for a few seconds.
    pub fn notify(&self, message: impl Into<String>) {
        let notice = self.notice;
        let message = message.into();
        notice.set(Some(message.clone()));
        set_timeout(
            move || {
                if notice.get_untracked().as_deref() == Some(message.as_str()) {
                    notice.set(None);
                }
            },
            Duration::from_secs(3),
        );
    }

    /// Opens `dialog` with the search text `query`.
    pub fn open_dialog(&self, dialog: Dialog, query: String) {
        self.query.set(query);
        self.selected.set(0);
        self.dialog.set(dialog);
    }

    /// Closes the dialog and gives focus back to the chart.
    pub fn close_dialog(&self) {
        self.dialog.set(Dialog::None);
        focus_chart();
    }
}

thread_local! {
    /// The Web keymap, built once.
    static KEYMAP: Keymap = web_keymap();
}

/// Returns the platform whose modifier names labels use.
pub fn platform() -> Platform {
    if net::is_mac() {
        Platform::MacOs
    } else {
        Platform::Linux
    }
}

/// Returns the shortcut label of `action`, or an empty string when unbound.
pub fn shortcut(action: ActionId) -> String {
    KEYMAP.with(|keymap| keymap.label(action, platform()))
}

/// Moves keyboard focus to the chart canvas.
pub fn focus_chart() {
    request_animation_frame(|| {
        if let Some(canvas) = document()
            .query_selector("[data-focus=chart]")
            .ok()
            .flatten()
            .and_then(|e| e.dyn_into::<HtmlElement>().ok())
        {
            let _ = canvas.focus();
        }
    });
}

/// Mounts the Terminal on the page body.
#[wasm_bindgen(start)]
pub fn start() {
    mount_to_body(App);
}

/// Returns the focus context of a key `event` in `shell`'s state.
fn focus_context(shell: Shell, event: &KeyboardEvent) -> FocusContext {
    if event.is_composing() {
        return FocusContext::ImeComposition;
    }
    match shell.dialog.get_untracked() {
        Dialog::Symbol => return FocusContext::SymbolSearch,
        Dialog::Indicators | Dialog::Interval => return FocusContext::Dialog,
        Dialog::None => {}
    }
    let active = document().active_element();
    if let Some(element) = &active {
        let tag = element.tag_name().to_ascii_lowercase();
        if matches!(tag.as_str(), "input" | "textarea" | "select") {
            return FocusContext::TextInput;
        }
        // The overview hides the chart, which may keep focus while hidden.
        if shell.overview.get_untracked() {
            return FocusContext::Overview;
        }
        if element
            .closest("[data-focus=chart]")
            .ok()
            .flatten()
            .is_some()
        {
            return FocusContext::Chart;
        }
    }
    if shell.overview.get_untracked() {
        FocusContext::Overview
    } else {
        FocusContext::Workspace
    }
}

/// Runs `command` in `shell`.
fn execute(shell: Shell, command: AppCommand) {
    match command {
        AppCommand::ToggleOverview => {
            shell.overview.update(|open| *open = !*open);
            if !shell.overview.get_untracked() {
                focus_chart();
            }
        }
        AppCommand::Undo => chart::run(ChartCommand::Undo),
        AppCommand::Redo => chart::run(ChartCommand::Redo),
        AppCommand::ResetView => chart::run(ChartCommand::ResetView),
        AppCommand::HideDrawings => chart::run(ChartCommand::ToggleDrawings),
        AppCommand::CancelDrawing => chart::run(ChartCommand::Cancel),
        AppCommand::DeleteSelection => chart::run(ChartCommand::Delete),
        AppCommand::Pan(bars) => chart::run(ChartCommand::Pan(bars)),
        AppCommand::PickTool(tool) => {
            if shell.overview.get_untracked() {
                shell.overview.set(false);
            }
            chart::run(ChartCommand::Tool(Some(tool)));
        }
        AppCommand::Workspace(action) => shell.workspace(action),
        AppCommand::OpenIndicators => shell.open_dialog(Dialog::Indicators, String::new()),
        AppCommand::OpenIntervalPrompt(text) => shell.open_dialog(Dialog::Interval, text),
        AppCommand::OpenSymbolSearch(text) => shell.open_dialog(Dialog::Symbol, text),
        AppCommand::OverviewBack => {
            if shell.sector.get_untracked().is_some() {
                shell.sector.set(None);
            } else {
                shell.overview.set(false);
                focus_chart();
            }
        }
        AppCommand::Watch => {
            let id = if shell.dialog.get_untracked() == Dialog::Symbol {
                shell
                    .hits
                    .with_untracked(|hits| hits.get(shell.selected.get_untracked()).cloned())
                    .map(|hit| hit.instrument_id)
            } else {
                Some(
                    shell
                        .workspaces
                        .with_untracked(|w| w.active().chart.instrument_id.clone()),
                )
            };
            if let Some(id) = id {
                shell.watchlist.update(|list| {
                    list.add(&id);
                });
                shell.notify(format!(
                    "Added {} to the watchlist",
                    crate::watchlist::symbol(&id)
                ));
                refresh_snapshot(shell, id);
            }
        }
        AppCommand::CloseDialog => shell.close_dialog(),
        AppCommand::SelectPrevious => shell.selected.update(|s| *s = s.saturating_sub(1)),
        AppCommand::SelectNext => shell.selected.update(|s| *s += 1),
        AppCommand::Submit => panels::submit(shell),
        AppCommand::Unavailable(title) => shell.notify(format!("{title} is not in this build yet")),
    }
}

/// Fetches Market's snapshot of `instrument_id` into the watchlist.
pub fn refresh_snapshot(shell: Shell, instrument_id: String) {
    spawn_local(async move {
        let url = format!(
            "/v1/market/snapshot?instrument_id={}",
            crate::market::encode(&instrument_id)
        );
        if let Ok(text) = net::fetch_text(&url).await {
            shell.watchlist.update(|list| {
                list.apply_snapshot(&text);
            });
        }
    });
}

/// The whole Terminal.
#[component]
fn App() -> impl IntoView {
    let shell = Shell::new();
    provide_context(shell);
    let handle = window_event_listener(leptos::ev::keydown, move |event: KeyboardEvent| {
        if event.default_prevented() {
            return;
        }
        let context = focus_context(shell, &event);
        let code = event.code();
        let key = event.key();
        let input = KeyInput {
            code: &code,
            key: &key,
            ctrl: event.ctrl_key(),
            meta: event.meta_key(),
            alt: event.alt_key(),
            shift: event.shift_key(),
        };
        let command = KEYMAP.with(|keymap| dispatch(keymap, context, input, net::is_mac()));
        if let Some(command) = command {
            event.prevent_default();
            execute(shell, command);
        }
    });
    on_cleanup(move || handle.remove());
    // Symbol search asks Market as the query changes.
    let request = StoredValue::new(0u64);
    Effect::new(move |_| {
        if shell.dialog.get() != Dialog::Symbol {
            return;
        }
        let query = shell.query.get();
        request.update_value(|n| *n += 1);
        let ticket = request.get_value();
        spawn_local(async move {
            let url = format!(
                "/v1/instruments?limit=20&q={}",
                crate::market::encode(query.trim())
            );
            let found = net::fetch_text(&url)
                .await
                .and_then(|text| parse_search(&text))
                .unwrap_or_default();
            if request.get_value() == ticket {
                let merged = shell
                    .watchlist
                    .with_untracked(|list| merge_hits(&query, found, list));
                shell.hits.set(merged);
                shell.selected.set(0);
            }
        });
    });
    // Watchlist prices refresh every few seconds.
    let refresh = move || {
        for row in shell.watchlist.get_untracked().rows() {
            refresh_snapshot(shell, row.instrument_id.clone());
        }
    };
    refresh();
    if let Ok(interval) = set_interval_with_handle(refresh, Duration::from_secs(10)) {
        on_cleanup(move || interval.clear());
    }
    view! {
        <div class="app" class:app--overview=move || shell.overview.get()>
            <panels::WorkspaceBar />
            <panels::TopBar />
            <panels::DrawingToolbar />
            <ChartArea />
            <panels::BottomPanel />
            <overview::Overview />
            <panels::WidgetPanel />
            <panels::Rail />
            <panels::Dialogs />
            <div class="notice" role="status" aria-live="polite">
                {move || shell.notice.get()}
            </div>
        </div>
    }
}

/// The chart card: legend, studies and the canvas.
#[component]
fn ChartArea() -> impl IntoView {
    let shell = expect_context::<Shell>();
    let canvas_ref = NodeRef::<leptos::html::Canvas>::new();
    let mounted = StoredValue::new(false);
    Effect::new(move |_| {
        let settings = shell.workspaces.with(|w| w.active().chart.clone());
        if let Some(canvas) = canvas_ref.get() {
            if !mounted.get_value() {
                mounted.set_value(true);
                chart::mount(canvas, shell);
                focus_chart();
            }
            chart::configure(settings);
        }
    });
    let title = move || {
        shell.workspaces.with(|w| {
            let chart = &w.active().chart;
            let tf = timeframe::by_token(&chart.timeframe).map_or("", |tf| tf.label);
            format!(
                "{} · {} · {}",
                crate::watchlist::symbol(&chart.instrument_id),
                tf,
                crate::watchlist::market_label(&chart.instrument_id)
            )
        })
    };
    let studies = move || shell.workspaces.with(|w| w.active().chart.studies.clone());
    view! {
        <section class="chart card" aria-label="Chart" hidden=move || shell.overview.get()>
            <div class="legend">
                <div class="legend__title">
                    <strong>{title}</strong>
                    <span class="legend__status" data-testid="chart-status">{move || shell.status.get()}</span>
                </div>
                <div class="legend__ohlc">{move || shell.legend.get()}</div>
                <ul class="legend__studies" aria-label="Indicators on the chart">
                    <For
                        each=studies
                        key=|study| study.key
                        children=move |study| {
                            let key = study.key;
                            let name = joseph_indicators::by_id(&study.id)
                                .map(studies::title)
                                .unwrap_or_else(|| study.id.clone());
                            let label = format!("Remove {name}");
                            view! {
                                <li>
                                    <span>{name}</span>
                                    <button
                                        class="icon-button icon-button--small"
                                        aria-label=label
                                        on:click=move |_| shell.workspace(WorkspaceAction::RemoveStudy(key))
                                    >
                                        "×"
                                    </button>
                                </li>
                            }
                        }
                    />
                </ul>
            </div>
            <canvas
                node_ref=canvas_ref
                class="chart__canvas"
                class:chart__canvas--tool=move || shell.tool.get().is_some()
                role="img"
                tabindex="0"
                data-focus="chart"
                on:pointerdown=move |ev| chart::pointer_down(&ev)
                on:pointermove=move |ev| chart::pointer_move(&ev)
                on:pointerup=move |ev| chart::pointer_up(&ev)
                on:pointerleave=move |_| chart::pointer_leave()
                on:dblclick=move |_| chart::double_click()
                on:wheel=move |ev| chart::wheel(&ev)
            ></canvas>
        </section>
    }
}
