// SPDX-License-Identifier: AGPL-3.0-only
//! The market overview page: Market's overview boards as a sector treemap
//! in place of the chart and bottom panel.

use super::{Shell, focus_chart, net};
use crate::overview::{Board, PERIODS, SATURATION, color, layout_board, parse_boards};
use crate::viewport::format_value;
use crate::workspace::WorkspaceAction;
use leptos::prelude::*;
use leptos::task::spawn_local;
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;

/// Formats `change` percent for labels.
fn percent(change: Option<f64>) -> String {
    change.map_or_else(|| "Unavailable".to_string(), |c| format!("{c:+.2}%"))
}

/// The overview page.
#[component]
pub fn Overview() -> impl IntoView {
    let shell = expect_context::<Shell>();
    let boards = RwSignal::new(None::<Result<Vec<(String, Board)>, String>>);
    let market = RwSignal::new(String::from("us"));
    let period = RwSignal::new(0usize);
    let size = RwSignal::new((0.0f64, 0.0f64));
    let board_ref = NodeRef::<leptos::html::Div>::new();
    let observed = StoredValue::new(false);
    Effect::new(move |_| {
        if !shell.overview.get() {
            return;
        }
        if boards.get_untracked().is_none() {
            spawn_local(async move {
                let result = net::fetch_text("/spike/overview")
                    .await
                    .and_then(|text| parse_boards(&text));
                boards.set(Some(result));
            });
        }
        if let Some(element) = board_ref.get()
            && !observed.get_value()
        {
            observed.set_value(true);
            let target = element.clone();
            let callback = Closure::<dyn FnMut(JsValue)>::new(move |_| {
                let rect = target.get_bounding_client_rect();
                size.set((rect.width(), rect.height()));
            });
            if let Ok(observer) = web_sys::ResizeObserver::new(callback.as_ref().unchecked_ref()) {
                observer.observe(&element);
            }
            callback.forget();
        }
    });
    let board = move || {
        boards.with(|loaded| match loaded {
            Some(Ok(list)) => list
                .iter()
                .find(|(id, _)| *id == market.get())
                .or_else(|| list.first())
                .cloned()
                .map(Ok),
            Some(Err(message)) => Some(Err(message.clone())),
            None => None,
        })
    };
    let options = move || {
        boards.with(|loaded| match loaded {
            Some(Ok(list)) => list
                .iter()
                .map(|(id, b)| (id.clone(), b.label.clone()))
                .collect(),
            _ => Vec::new(),
        })
    };
    let open_tile = move |instrument: Option<String>, ticker: String| match instrument {
        Some(id) => {
            shell.workspace(WorkspaceAction::SetInstrument(id));
            shell.overview.set(false);
            focus_chart();
        }
        None => shell.notify(format!("{ticker} has no chart source in this build")),
    };
    let legend = move || {
        let limit = SATURATION[period.get().min(SATURATION.len() - 1)];
        [-1.0, -2.0 / 3.0, -1.0 / 3.0, 0.0, 1.0 / 3.0, 2.0 / 3.0, 1.0]
            .into_iter()
            .map(|f| {
                let change = f * limit;
                view! { <li style=format!("background:{}", color(Some(change), limit))>{percent(Some(change))}</li> }
            })
            .collect_view()
    };
    view! {
        <section
            class="overview card"
            aria-label="Market overview"
            data-focus="overview"
            hidden=move || !shell.overview.get()
        >
            <header class="overview__bar">
                <h1>"Market overview"</h1>
                <label>
                    "Market"
                    <select
                        class="select"
                        aria-label="Market"
                        prop:value=move || market.get()
                        on:change=move |ev| {
                            market.set(event_target_value(&ev));
                            shell.sector.set(None);
                        }
                    >
                        {move || options().into_iter().map(|(id, label)| view! { <option value=id>{label}</option> }).collect_view()}
                    </select>
                </label>
                <label>
                    "Period"
                    <select
                        class="select"
                        aria-label="Period"
                        prop:value=move || PERIODS[period.get()].to_string()
                        on:change=move |ev| {
                            let value = event_target_value(&ev);
                            period.set(PERIODS.iter().position(|p| *p == value).unwrap_or(0));
                        }
                    >
                        {PERIODS.into_iter().map(|p| view! { <option value=p>{p}</option> }).collect_view()}
                    </select>
                </label>
                <Show when=move || shell.sector.get().is_some()>
                    <button class="text-button" on:click=move |_| shell.sector.set(None)>"All sectors"</button>
                </Show>
                <span class="overview__universe">
                    {move || board().and_then(Result::ok).map(|(_, b)| format!("{} · {}", b.universe, b.currency))}
                </span>
                <span class="spacer"></span>
                <ol class="overview__legend" aria-label="Color scale">{legend}</ol>
            </header>
            <div class="overview__board" node_ref=board_ref>
                {move || {
                    let (width, height) = size.get();
                    match board() {
                        None => view! { <p class="empty">"Loading market overview"</p> }.into_any(),
                        Some(Err(message)) => view! { <p class="empty">{message}</p> }.into_any(),
                        Some(Ok((id, board))) => {
                            let sector = shell.sector.get();
                            let layout = layout_board(&id, &board, period.get(), sector.as_deref(), width, height);
                            let currency = board.currency.clone();
                            let overflow = layout
                                .overflow
                                .into_iter()
                                .map(|name| {
                                    let zoom = name.clone();
                                    view! { <button class="text-button" on:click=move |_| shell.sector.set(Some(zoom.clone()))>{name}</button> }
                                })
                                .collect_view();
                            let sectors = layout
                                .sectors
                                .into_iter()
                                .map(|s| {
                                    let zoom = s.name.clone();
                                    let currency = currency.clone();
                                    let r = s.rect;
                                    view! {
                                        <div
                                            class="sector"
                                            style=format!("left:{}px;top:{}px;width:{}px;height:{}px", r.x, r.y, r.w, r.h)
                                        >
                                            <button
                                                class="sector__title"
                                                aria-label=format!("{} sector", s.name)
                                                on:click=move |_| shell.sector.set(Some(zoom.clone()))
                                            >
                                                {s.name.clone()}
                                            </button>
                                        </div>
                                        {s
                                            .tiles
                                            .into_iter()
                                            .map(|t| {
                                                let r = t.rect;
                                                let big = r.w > 70.0 && r.h > 40.0;
                                                let label = format!(
                                                    "{} {} {} {} {}{}",
                                                    t.ticker,
                                                    t.name,
                                                    percent(t.change),
                                                    format_value(t.price, 2),
                                                    currency,
                                                    if t.instrument_id.is_some() { " Open chart" } else { "" }
                                                );
                                                let instrument = t.instrument_id.clone();
                                                let ticker = t.ticker.clone();
                                                let shown_ticker = t.ticker.clone();
                                                let shown_change = percent(t.change);
                                                let disabled = t.instrument_id.is_none().then_some("true");
                                                let style = format!(
                                                    "left:{}px;top:{}px;width:{}px;height:{}px;background:{}",
                                                    r.x, r.y, r.w.max(0.0), r.h.max(0.0), t.color
                                                );
                                                view! {
                                                    <button
                                                        class="tile"
                                                        aria-label=label.clone()
                                                        title=label
                                                        aria-disabled=disabled
                                                        style=style
                                                        on:click=move |_| open_tile(instrument.clone(), ticker.clone())
                                                    >
                                                        {big.then(|| view! {
                                                            <span class="tile__ticker">{shown_ticker}</span>
                                                            <span class="tile__change">{shown_change}</span>
                                                        })}
                                                    </button>
                                                }
                                            })
                                            .collect_view()}
                                    }
                                })
                                .collect_view();
                            view! {
                                <div class="overview__overflow">{overflow}</div>
                                {sectors}
                            }
                            .into_any()
                        }
                    }
                }}
            </div>
        </section>
    }
}
