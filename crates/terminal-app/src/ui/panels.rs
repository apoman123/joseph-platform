// SPDX-License-Identifier: AGPL-3.0-only
//! The shell's bars and panels: workspace tabs, top bar, drawing toolbar,
//! bottom panel, right rail with its widgets, and the dialogs.

use super::chart::{self, ChartCommand};
use super::{BottomTab, Dialog, Shell, Widget, focus_chart, shortcut};
use crate::studies;
use crate::timeframe;
use crate::watchlist::{market_label, symbol};
use crate::workspace::{ChartStyle, WorkspaceAction};
use joseph_drawing_core::{Tool, ToolGroup};
use joseph_terminal_keymap::ActionId;
use leptos::prelude::*;

/// Toolbar groups in display order, with their titles.
const GROUPS: [(ToolGroup, &str); 8] = [
    (ToolGroup::Lines, "Lines"),
    (ToolGroup::Fibonacci, "Fibonacci"),
    (ToolGroup::Patterns, "Patterns"),
    (ToolGroup::Forecasting, "Forecasting and measurement"),
    (ToolGroup::Studies, "Volume and studies"),
    (ToolGroup::Shapes, "Shapes and brushes"),
    (ToolGroup::Annotation, "Text and marks"),
    (ToolGroup::Cursor, "Eraser, measure and zoom"),
];

/// Returns the SVG path of the icon of `group`.
fn group_icon(group: ToolGroup) -> &'static str {
    match group {
        ToolGroup::Lines => "M4 20 20 4M4 20h0M20 4h0",
        ToolGroup::Fibonacci => "M3 5h18M3 10h18M3 14h18M3 19h18",
        ToolGroup::Patterns => "M3 18 8 8l4 6 4-10 5 14",
        ToolGroup::Forecasting => "M4 20V4M4 20h16M8 16l4-5 3 3 5-7",
        ToolGroup::Studies => "M5 20V10M10 20V6M15 20v-8M20 20V4",
        ToolGroup::Shapes => "M4 6h16v12H4z",
        ToolGroup::Annotation => "M5 5h14M12 5v14",
        ToolGroup::Cursor => "M5 19 19 5M8 5h11v11",
    }
}

/// Returns the shortcut label of drawing `tool`, or nothing when unbound.
fn tool_shortcut(tool: Tool) -> String {
    ActionId::from_id(tool.id())
        .map(shortcut)
        .unwrap_or_default()
}

/// Returns `title` followed by its `shortcut` in parentheses when bound.
fn titled(title: &str, shortcut: &str) -> String {
    if shortcut.is_empty() {
        title.to_string()
    } else {
        format!("{title} ({shortcut})")
    }
}

/// The workspace tab strip.
#[component]
pub fn WorkspaceBar() -> impl IntoView {
    let shell = expect_context::<Shell>();
    let editing = RwSignal::new(None::<u32>);
    let tabs = move || {
        shell.workspaces.with(|w| {
            w.tabs()
                .iter()
                .enumerate()
                .map(|(i, tab)| (tab.id, tab.name.clone(), i == w.active_index()))
                .collect::<Vec<_>>()
        })
    };
    view! {
        <nav class="workspaces" aria-label="Workspaces">
            <span class="brand" aria-hidden="true">"J"</span>
            <div class="workspaces__tabs" role="tablist">
                <For
                    each=tabs
                    key=|tab| tab.clone()
                    children=move |(id, name, active)| {
                        let rename = name.clone();
                        view! {
                            <div class="workspace-tab" class:workspace-tab--active=active>
                                <Show
                                    when=move || editing.get() == Some(id)
                                    fallback={
                                        let name = name.clone();
                                        move || {
                                            let name = name.clone();
                                            view! {
                                                <button
                                                    class="workspace-tab__name"
                                                    role="tab"
                                                    aria-selected=if active { "true" } else { "false" }
                                                    title="Double-click to rename"
                                                    on:click=move |_| shell.workspace(WorkspaceAction::Activate(id))
                                                    on:dblclick=move |_| editing.set(Some(id))
                                                >
                                                    {name}
                                                </button>
                                            }
                                        }
                                    }
                                >
                                    <input
                                        class="workspace-tab__input"
                                        aria-label="Workspace name"
                                        prop:value=rename.clone()
                                        autofocus
                                        on:keydown=move |ev| {
                                            let key = ev.key();
                                            if key == "Enter" {
                                                shell.workspace(WorkspaceAction::Rename(id, event_target_value(&ev)));
                                                editing.set(None);
                                            } else if key == "Escape" {
                                                editing.set(None);
                                            }
                                        }
                                        on:blur=move |ev| {
                                            shell.workspace(WorkspaceAction::Rename(id, event_target_value(&ev)));
                                            editing.set(None);
                                        }
                                    />
                                </Show>
                                <button
                                    class="icon-button icon-button--small"
                                    aria-label=format!("Close {name}")
                                    title=titled("Close workspace", &shortcut(ActionId::CloseWorkspace))
                                    on:click=move |_| shell.workspace(WorkspaceAction::Close(id))
                                >
                                    "×"
                                </button>
                            </div>
                        }
                    }
                />
            </div>
            <button
                class="icon-button"
                aria-label="New workspace"
                title=titled("New workspace", &shortcut(ActionId::NewWorkspace))
                on:click=move |_| shell.workspace(WorkspaceAction::New)
            >
                "+"
            </button>
        </nav>
    }
}

/// The top bar: symbol, intervals, style, indicators, undo/redo, overview.
#[component]
pub fn TopBar() -> impl IntoView {
    let shell = expect_context::<Shell>();
    let chart = move || shell.workspaces.with(|w| w.active().chart.clone());
    let current_tf = move || {
        shell
            .workspaces
            .with(|w| w.active().chart.timeframe.clone())
    };
    view! {
        <header class="topbar" aria-label="Chart toolbar">
            <button
                class="topbar__symbol"
                aria-label="Symbol search"
                on:click=move |_| shell.open_dialog(Dialog::Symbol, String::new())
            >
                <svg viewBox="0 0 24 24" aria-hidden="true"><path d="M10 4a6 6 0 1 0 0 12 6 6 0 0 0 0-12zM15 15l5 5" /></svg>
                <strong>{move || symbol(&chart().instrument_id).to_string()}</strong>
            </button>
            <span class="divider" aria-hidden="true"></span>
            <div class="segmented" role="group" aria-label="Interval">
                {timeframe::QUICK
                    .into_iter()
                    .filter_map(timeframe::by_token)
                    .map(|tf| {
                        view! {
                            <button
                                class="segmented__item"
                                aria-pressed=move || if current_tf() == tf.token { "true" } else { "false" }
                                on:click=move |_| {
                                    shell.workspace(WorkspaceAction::SetTimeframe(tf.token.into()));
                                    focus_chart();
                                }
                            >
                                {tf.label}
                            </button>
                        }
                    })
                    .collect_view()}
            </div>
            <select
                class="select"
                aria-label="All intervals"
                prop:value=current_tf
                on:change=move |ev| {
                    shell.workspace(WorkspaceAction::SetTimeframe(event_target_value(&ev)));
                    focus_chart();
                }
            >
                {timeframe::ALL
                    .into_iter()
                    .map(|tf| view! { <option value=tf.token>{tf.label}</option> })
                    .collect_view()}
            </select>
            <span class="divider" aria-hidden="true"></span>
            <select
                class="select"
                aria-label="Chart style"
                prop:value=move || chart().style.id()
                on:change=move |ev| {
                    if let Some(style) = ChartStyle::from_id(&event_target_value(&ev)) {
                        shell.workspace(WorkspaceAction::SetStyle(style));
                    }
                    focus_chart();
                }
            >
                {[ChartStyle::Candles, ChartStyle::HeikinAshi]
                    .into_iter()
                    .map(|style| view! { <option value=style.id()>{style.title()}</option> })
                    .collect_view()}
            </select>
            <button
                class="text-button"
                title="Indicators (/)"
                on:click=move |_| shell.open_dialog(Dialog::Indicators, String::new())
            >
                <svg viewBox="0 0 24 24" aria-hidden="true"><path d="M3 17l5-6 4 4 8-9" /></svg>
                "Indicators"
            </button>
            <span class="divider" aria-hidden="true"></span>
            <button
                class="icon-button"
                aria-label="Undo"
                title=titled("Undo", &shortcut(ActionId::Undo))
                disabled=move || !shell.history.get().0
                on:click=move |_| chart::run(ChartCommand::Undo)
            >
                <svg viewBox="0 0 24 24" aria-hidden="true"><path d="M9 7 4 12l5 5M4 12h11a5 5 0 0 1 0 10h-2" /></svg>
            </button>
            <button
                class="icon-button"
                aria-label="Redo"
                title=titled("Redo", &shortcut(ActionId::Redo))
                disabled=move || !shell.history.get().1
                on:click=move |_| chart::run(ChartCommand::Redo)
            >
                <svg viewBox="0 0 24 24" aria-hidden="true"><path d="m15 7 5 5-5 5M20 12H9a5 5 0 0 0 0 10h2" /></svg>
            </button>
            <span class="spacer"></span>
            <button
                class="icon-button"
                aria-label="Market overview"
                aria-pressed=move || if shell.overview.get() { "true" } else { "false" }
                title=titled("Market overview", &shortcut(ActionId::Overview))
                on:click=move |_| super::execute(shell, crate::keys::AppCommand::ToggleOverview)
            >
                <svg viewBox="0 0 24 24" aria-hidden="true"><path d="M3 3h11v10H3zM14 3h7v6h-7zM14 9h7v12h-7zM3 13h11v8H3z" /></svg>
            </button>
        </header>
    }
}

/// The drawing toolbar on the chart's left.
#[component]
pub fn DrawingToolbar() -> impl IntoView {
    let shell = expect_context::<Shell>();
    let open = RwSignal::new(None::<ToolGroup>);
    let pick = move |tool: Option<Tool>| {
        open.set(None);
        chart::run(ChartCommand::Tool(tool));
        focus_chart();
    };
    view! {
        <nav class="drawbar" aria-label="Drawing tools" hidden=move || shell.overview.get()>
            <button
                class="tool-button"
                aria-label="Cursor"
                aria-pressed=move || if shell.tool.get().is_none() { "true" } else { "false" }
                on:click=move |_| pick(None)
            >
                <svg viewBox="0 0 24 24" aria-hidden="true"><path d="M6 3v16l4-4 3 6 2-1-3-6h6z" /></svg>
            </button>
            {GROUPS
                .into_iter()
                .map(|(group, title)| {
                    let tools: Vec<Tool> = Tool::ALL.into_iter().filter(|t| t.group() == group).collect();
                    let in_group = move || shell.tool.get().is_some_and(|t| t.group() == group);
                    view! {
                        <div class="drawbar__group">
                            <button
                                class="tool-button"
                                aria-label=title
                                aria-haspopup="menu"
                                aria-expanded=move || if open.get() == Some(group) { "true" } else { "false" }
                                aria-pressed=move || if in_group() { "true" } else { "false" }
                                on:click=move |_| open.update(|o| *o = if *o == Some(group) { None } else { Some(group) })
                            >
                                <svg viewBox="0 0 24 24" aria-hidden="true"><path d=group_icon(group) /></svg>
                            </button>
                            <Show when=move || open.get() == Some(group)>
                                <div class="flyout" role="menu" aria-label=title>
                                    {tools
                                        .iter()
                                        .map(|&tool| {
                                            view! {
                                                <button
                                                    class="flyout__item"
                                                    role="menuitemradio"
                                                    aria-checked=move || if shell.tool.get() == Some(tool) { "true" } else { "false" }
                                                    on:click=move |_| pick(Some(tool))
                                                >
                                                    <span>{tool.title()}</span>
                                                    <kbd>{tool_shortcut(tool)}</kbd>
                                                </button>
                                            }
                                        })
                                        .collect_view()}
                                </div>
                            </Show>
                        </div>
                    }
                })
                .collect_view()}
            <span class="spacer"></span>
            <button
                class="tool-button"
                aria-label="Hide drawings"
                aria-pressed=move || if shell.hidden.get() { "true" } else { "false" }
                title=titled("Hide drawings", &shortcut(ActionId::HideDrawings))
                on:click=move |_| chart::run(ChartCommand::ToggleDrawings)
            >
                <svg viewBox="0 0 24 24" aria-hidden="true"><path d="M2 12s4-7 10-7 10 7 10 7-4 7-10 7S2 12 2 12zM12 9a3 3 0 1 0 0 6 3 3 0 0 0 0-6z" /></svg>
            </button>
            <button
                class="tool-button"
                aria-label="Delete selected drawing"
                title="Delete selected drawing (Delete)"
                on:click=move |_| chart::run(ChartCommand::Delete)
            >
                <svg viewBox="0 0 24 24" aria-hidden="true"><path d="M4 7h16M9 7V4h6v3M6 7l1 13h10l1-13" /></svg>
            </button>
        </nav>
    }
}

/// The bottom panel with its tab strip.
#[component]
pub fn BottomPanel() -> impl IntoView {
    let shell = expect_context::<Shell>();
    let tabs = [
        (BottomTab::Indicators, "Indicators"),
        (BottomTab::Log, "Stream log"),
        (BottomTab::Shortcuts, "Shortcuts"),
    ];
    view! {
        <section class="bottom card" aria-label="Bottom panel" hidden=move || shell.overview.get()>
            <div class="bottom__tabs" role="tablist">
                {tabs
                    .into_iter()
                    .map(|(tab, title)| {
                        view! {
                            <button
                                class="bottom__tab"
                                role="tab"
                                aria-selected=move || if shell.bottom.get() == Some(tab) { "true" } else { "false" }
                                on:click=move |_| shell.bottom.update(|b| *b = if *b == Some(tab) { None } else { Some(tab) })
                            >
                                {title}
                            </button>
                        }
                    })
                    .collect_view()}
            </div>
            <Show when=move || shell.bottom.get().is_some()>
                <div class="bottom__content" role="tabpanel">
                    {move || match shell.bottom.get() {
                        Some(BottomTab::Indicators) => indicators_tab(shell).into_any(),
                        Some(BottomTab::Log) => view! {
                            <ol class="log">
                                {move || shell.log.get().into_iter().rev().map(|line| view! { <li>{line}</li> }).collect_view()}
                            </ol>
                        }
                        .into_any(),
                        Some(BottomTab::Shortcuts) => shortcuts_tab().into_any(),
                        None => ().into_any(),
                    }}
                </div>
            </Show>
        </section>
    }
}

/// Lists the studies on the chart with remove buttons.
fn indicators_tab(shell: Shell) -> impl IntoView {
    view! {
        <table class="table">
            <thead><tr><th>"Indicator"</th><th>"Pane"</th><th></th></tr></thead>
            <tbody>
                {move || {
                    shell
                        .workspaces
                        .with(|w| w.active().chart.studies.clone())
                        .into_iter()
                        .map(|study| {
                            let builtin = joseph_indicators::by_id(&study.id);
                            let name = builtin.map(|b| b.spec.name).unwrap_or("Unknown").to_string();
                            let pane = if builtin.is_some_and(|b| b.spec.placement == joseph_indicators::Placement::Overlay) {
                                "Price"
                            } else {
                                "Own pane"
                            };
                            let key = study.key;
                            view! {
                                <tr>
                                    <td>{name}</td>
                                    <td>{pane}</td>
                                    <td>
                                        <button class="text-button" on:click=move |_| shell.workspace(WorkspaceAction::RemoveStudy(key))>
                                            "Remove"
                                        </button>
                                    </td>
                                </tr>
                            }
                        })
                        .collect_view()
                }}
            </tbody>
        </table>
    }
}

/// Lists the configurable actions with their Web shortcuts.
fn shortcuts_tab() -> impl IntoView {
    view! {
        <table class="table">
            <thead><tr><th>"Action"</th><th>"Shortcut"</th></tr></thead>
            <tbody>
                {ActionId::ALL
                    .into_iter()
                    .map(|action| view! { <tr><td>{action.title()}</td><td><kbd>{shortcut(action)}</kbd></td></tr> })
                    .collect_view()}
            </tbody>
        </table>
    }
}

/// The open right-side widget.
#[component]
pub fn WidgetPanel() -> impl IntoView {
    let shell = expect_context::<Shell>();
    view! {
        <aside class="widget card" hidden=move || shell.widget.get().is_none()>
            {move || match shell.widget.get() {
                Some(Widget::Watchlist) => watchlist(shell).into_any(),
                Some(Widget::Objects) => objects(shell).into_any(),
                None => ().into_any(),
            }}
        </aside>
    }
}

/// The watchlist widget.
fn watchlist(shell: Shell) -> impl IntoView {
    let current = move || {
        shell
            .workspaces
            .with(|w| w.active().chart.instrument_id.clone())
    };
    view! {
        <section class="watchlist" aria-label="Watchlist">
            <header class="widget__header">
                <h2>"Watchlist"</h2>
                <button
                    class="icon-button icon-button--small"
                    aria-label="Add chart symbol to watchlist"
                    title=titled("Add to watchlist", &shortcut(ActionId::Watch))
                    on:click=move |_| super::execute(shell, crate::keys::AppCommand::Watch)
                >
                    "+"
                </button>
            </header>
            <ul class="watchlist__rows">
                {move || {
                    shell
                        .watchlist
                        .get()
                        .rows()
                        .iter()
                        .map(|row| {
                            let id = row.instrument_id.clone();
                            let open_id = id.clone();
                            let remove_id = id.clone();
                            let active = current() == id;
                            let change = row.change_pct;
                            view! {
                                <li class="watch-row" class:watch-row--active=active>
                                    <button
                                        class="watch-row__open"
                                        aria-label=format!("Open {} {}", symbol(&id), market_label(&id))
                                        on:click=move |_| {
                                            shell.workspace(WorkspaceAction::SetInstrument(open_id.clone()));
                                            focus_chart();
                                        }
                                    >
                                        <span class="watch-row__symbol">{symbol(&id).to_string()}</span>
                                        <span class="watch-row__market">{market_label(&id)}</span>
                                        <span class="watch-row__last">{row.last.clone().unwrap_or_else(|| "—".into())}</span>
                                        <span
                                            class="watch-row__change"
                                            class:up=change.is_some_and(|c| c >= 0.0)
                                            class:down=change.is_some_and(|c| c < 0.0)
                                        >
                                            {change.map(|c| format!("{c:+.2}%")).unwrap_or_default()}
                                        </span>
                                    </button>
                                    <button
                                        class="icon-button icon-button--small watch-row__remove"
                                        aria-label=format!("Remove {} from watchlist", symbol(&id))
                                        on:click=move |_| shell.watchlist.update(|list| {
                                            list.remove(&remove_id);
                                        })
                                    >
                                        "×"
                                    </button>
                                </li>
                            }
                        })
                        .collect_view()
                }}
            </ul>
        </section>
    }
}

/// The object tree widget: the chart's drawings.
fn objects(shell: Shell) -> impl IntoView {
    view! {
        <section class="objects" aria-label="Object tree">
            <header class="widget__header"><h2>"Object tree"</h2></header>
            <Show
                when=move || !shell.objects.get().is_empty()
                fallback=|| view! { <p class="empty">"No drawings"</p> }
            >
                <ol class="objects__rows">
                    {move || shell.objects.get().into_iter().map(|(id, title)| view! { <li data-id=id>{title}</li> }).collect_view()}
                </ol>
            </Show>
        </section>
    }
}

/// The right rail of widget buttons.
#[component]
pub fn Rail() -> impl IntoView {
    let shell = expect_context::<Shell>();
    let button = move |widget: Widget, title: &'static str, icon: &'static str| {
        view! {
            <button
                class="tool-button"
                aria-label=title
                aria-pressed=move || if shell.widget.get() == Some(widget) { "true" } else { "false" }
                on:click=move |_| shell.widget.update(|w| *w = if *w == Some(widget) { None } else { Some(widget) })
            >
                <svg viewBox="0 0 24 24" aria-hidden="true"><path d=icon /></svg>
            </button>
        }
    };
    view! {
        <nav class="rail" aria-label="Widgets">
            {button(Widget::Watchlist, "Watchlist", "M4 6h16M4 12h16M4 18h10")}
            {button(Widget::Objects, "Object tree", "M5 4v16M5 8h6M5 14h6M13 6h6v4h-6zM13 12h6v4h-6z")}
        </nav>
    }
}

/// Commits the open dialog's highlighted row.
pub fn submit(shell: Shell) {
    let index = shell.selected.get_untracked();
    match shell.dialog.get_untracked() {
        Dialog::Symbol => {
            let hit = shell.hits.with_untracked(|hits| hits.get(index).cloned());
            if let Some(hit) = hit {
                shell.workspace(WorkspaceAction::SetInstrument(hit.instrument_id));
                shell.close_dialog();
            }
        }
        Dialog::Indicators => {
            let found = studies::search(&shell.query.get_untracked());
            if let Some(builtin) = found.get(index) {
                shell.workspace(WorkspaceAction::AddStudy(builtin.spec.id.to_string()));
                shell.close_dialog();
            }
        }
        Dialog::Interval => match timeframe::from_prompt(&shell.query.get_untracked()) {
            Some(tf) => {
                shell.workspace(WorkspaceAction::SetTimeframe(tf.token.into()));
                shell.close_dialog();
            }
            None => shell.notify("Market serves no such interval"),
        },
        Dialog::None => {}
    }
}

/// The dialogs: symbol search, indicators and the interval prompt.
#[component]
pub fn Dialogs() -> impl IntoView {
    let shell = expect_context::<Shell>();
    let input_ref = NodeRef::<leptos::html::Input>::new();
    Effect::new(move |_| {
        if shell.dialog.get() != Dialog::None
            && let Some(input) = input_ref.get()
        {
            let _ = input.focus();
            let end = input.value().len() as u32;
            let _ = input.set_selection_range(end, end);
        }
    });
    let title = move || match shell.dialog.get() {
        Dialog::Symbol => "Symbol search",
        Dialog::Indicators => "Indicators",
        Dialog::Interval => "Interval",
        Dialog::None => "",
    };
    let rows = move || -> Vec<(String, String, String)> {
        let query = shell.query.get();
        match shell.dialog.get() {
            Dialog::Symbol => shell
                .hits
                .get()
                .into_iter()
                .map(|hit| {
                    let detail = format!(
                        "{}{}",
                        market_label(&hit.instrument_id),
                        hit.name.map(|n| format!(" · {n}")).unwrap_or_default()
                    );
                    (hit.instrument_id, hit.display_symbol, detail)
                })
                .collect(),
            Dialog::Indicators => studies::search(&query)
                .into_iter()
                .map(|b| {
                    let category = studies::category_title(b.spec.category).to_string();
                    (b.spec.id.to_string(), b.spec.name.to_string(), category)
                })
                .collect(),
            Dialog::Interval => timeframe::from_prompt(&query)
                .map(|tf| {
                    vec![(
                        tf.token.to_string(),
                        tf.label.to_string(),
                        "Press Enter".to_string(),
                    )]
                })
                .unwrap_or_default(),
            Dialog::None => Vec::new(),
        }
    };
    view! {
        <Show when=move || shell.dialog.get() != Dialog::None>
            <div class="scrim" on:click=move |_| shell.close_dialog()></div>
            <div class="dialog" role="dialog" aria-modal="true" aria-label=title>
                <header class="dialog__header">
                    <h2>{title}</h2>
                    <button class="icon-button icon-button--small" aria-label="Close" on:click=move |_| shell.close_dialog()>"×"</button>
                </header>
                <input
                    node_ref=input_ref
                    class="field"
                    aria-label=move || format!("{} query", title())
                    placeholder=move || match shell.dialog.get() {
                        Dialog::Interval => "5, 1h, 4h, D, W, M",
                        _ => "Search",
                    }
                    prop:value=move || shell.query.get()
                    on:input=move |ev| {
                        shell.query.set(event_target_value(&ev));
                        shell.selected.set(0);
                    }
                />
                <ul class="dialog__list" role="listbox" aria-label=move || format!("{} results", title())>
                    {move || {
                        let selected = shell.selected.get();
                        rows()
                            .into_iter()
                            .take(60)
                            .enumerate()
                            .map(|(i, (id, name, detail))| {
                                view! {
                                    <li
                                        class="dialog__row"
                                        role="option"
                                        data-id=id
                                        aria-selected=if i == selected { "true" } else { "false" }
                                        on:click=move |_| {
                                            shell.selected.set(i);
                                            submit(shell);
                                        }
                                    >
                                        <span class="dialog__name">{name}</span>
                                        <span class="dialog__detail">{detail}</span>
                                    </li>
                                }
                            })
                            .collect_view()
                    }}
                </ul>
            </div>
        </Show>
    }
}
