// SPDX-License-Identifier: MIT
//! Leptos tile layer mounted by the Terminal heatmap feature.

use leptos::{mount::mount_to, prelude::*};
use serde::Deserialize;
use std::{any::Any, collections::HashMap};
use wasm_bindgen::prelude::*;
use web_sys::HtmlElement;

/// Class names generated from the host application's heatmap stylesheet.
#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TileClasses {
    /// Interactive tile class.
    tile: String,
    /// Placeholder for a hidden tile.
    hidden_tile: String,
    /// Letter badge class.
    badge: String,
    /// First text line class.
    tile_title: String,
    /// Second text line class.
    tile_value: String,
}

/// One display-ready tile provided by the host feature.
#[derive(Clone, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct Tile {
    /// Stable identity for retaining focus through data and layout updates.
    key: String,
    /// Position used by the host's delegated tile events.
    position: usize,
    /// Left edge in CSS pixels.
    x: f64,
    /// Top edge in CSS pixels.
    y: f64,
    /// Width in CSS pixels.
    width: f64,
    /// Height in CSS pixels.
    height: f64,
    /// Tile background color.
    fill: String,
    /// Text foreground color.
    ink: String,
    /// Accessible name, or None for a hidden placeholder.
    label: Option<String>,
    /// Whether a click can open the instrument chart.
    chartable: bool,
    /// Whether this is the keyboard entry point for the tile grid.
    tabbable: bool,
    /// Optional visible first line.
    title: Option<String>,
    /// First line font size in CSS pixels.
    title_size: f64,
    /// Optional visible second line.
    value: Option<String>,
    /// Second line font size in CSS pixels.
    value_size: f64,
    /// Optional badge letter.
    letter: String,
    /// Badge diameter in CSS pixels. Zero hides the badge.
    badge: f64,
}

/// Signal for a mounted tile. Geometry and text update without replacing its DOM node.
#[derive(Clone)]
struct TileSignal {
    /// Stable tile identity.
    key: String,
    /// Latest presentation state for the existing node.
    state: ArcRwSignal<Tile>,
}

/// Owns the Leptos DOM and signals for a single Terminal heatmap.
#[wasm_bindgen]
pub struct HeatmapTileLayer {
    /// Current rows in visual and keyboard order.
    rows: ArcRwSignal<Vec<TileSignal>>,
    /// Dropping the mount handle unmounts the DOM and releases the reactive owner.
    _mount: Box<dyn Any>,
}

#[wasm_bindgen]
impl HeatmapTileLayer {
    /// Updates the mounted layer with the ordered `tiles` presentation array.
    /// Retains nodes when their keys survive. Returns a JavaScript error when
    /// the caller supplies an invalid presentation array.
    pub fn update(&self, tiles: JsValue) -> Result<(), JsValue> {
        let values: Vec<Tile> = serde_wasm_bindgen::from_value(tiles)?;
        let previous: HashMap<_, _> = self.rows.with_untracked(|rows| {
            rows.iter()
                .cloned()
                .map(|row| (row.key.clone(), row.state))
                .collect()
        });
        let next = values
            .into_iter()
            .map(|tile| {
                let key = tile.key.clone();
                let state = if let Some(state) = previous.get(&key) {
                    if !state.with_untracked(|old| old == &tile) {
                        state.set(tile);
                    }
                    state.clone()
                } else {
                    ArcRwSignal::new(tile)
                };
                TileSignal { key, state }
            })
            .collect::<Vec<_>>();
        if !self.rows.with_untracked(|rows| {
            rows.iter()
                .map(|row| &row.key)
                .eq(next.iter().map(|row| &row.key))
        }) {
            self.rows.set(next);
        }
        Ok(())
    }
}

/// Mounts an empty Leptos tile layer into the supplied `host` element.
/// The `classes` value names CSS module classes for tile presentation.
/// Returns an owned layer whose generated `free()` method unmounts it.
/// Invalid class mappings return a JavaScript error.
#[wasm_bindgen]
pub fn mount_heatmap_tiles(
    host: HtmlElement,
    classes: JsValue,
) -> Result<HeatmapTileLayer, JsValue> {
    let classes: TileClasses = serde_wasm_bindgen::from_value(classes)?;
    let rows = ArcRwSignal::new(Vec::<TileSignal>::new());
    let signal = rows.clone();
    let mount = mount_to(host, move || {
        view! {
            <For
                each=move || signal.get()
                key=|row| row.key.clone()
                children=move |row| tile_view(row.state, classes.clone())
            />
        }
    });
    Ok(HeatmapTileLayer {
        rows,
        _mount: Box::new(mount),
    })
}

/// Renders `state` as a stable, accessible tile with the host's CSS `classes`.
/// Reactive attributes reflect layout, labels and whether the tile is hidden.
fn tile_view(state: ArcRwSignal<Tile>, classes: TileClasses) -> impl IntoView {
    let position = state.clone();
    let class = state.clone();
    let style = state.clone();
    let role = state.clone();
    let disabled = state.clone();
    let tab = state.clone();
    let label = state.clone();
    let hidden = state.clone();
    let badge = state.clone();
    let title = state.clone();
    view! {
        <div
            data-tile=move || position.with(|tile| tile.label.as_ref().map(|_| tile.position))
            class=move || class.with(|tile| if tile.label.is_some() { classes.tile.clone() } else { classes.hidden_tile.clone() })
            style=move || style.with(|tile| format!("left:{}px;top:{}px;width:{}px;height:{}px;background:{};color:{}", tile.x, tile.y, tile.width, tile.height, if tile.label.is_some() { &tile.fill } else { "var(--abyss)" }, tile.ink))
            role=move || role.with(|tile| tile.label.as_ref().map(|_| "button"))
            tabindex=move || tab.with(|tile| tile.label.as_ref().map(|_| if tile.tabbable { 0_i32 } else { -1 }))
            aria-label=move || label.with(|tile| tile.label.clone())
            aria-hidden=move || hidden.with(|tile| tile.label.is_none().then_some("true"))
            aria-disabled=move || disabled.with(|tile| (tile.label.is_some() && !tile.chartable).then_some("true"))
        >
            {move || badge.with(|tile| (tile.label.is_some() && tile.badge > 0.0).then(|| view! {
                <span class=classes.badge.clone() aria-hidden="true"
                    style=format!("width:{}px;height:{}px;font-size:{}px", tile.badge, tile.badge, (tile.badge * 0.55).round())>
                    {tile.letter.clone()}
                </span>
            }))}
            {move || title.with(|tile| tile.title.as_ref().map(|text| view! {
                <span class=classes.tile_title.clone() style=format!("font-size:{}px", tile.title_size)>{text.clone()}</span>
            }))}
            {" "}
            {move || state.with(|tile| tile.value.as_ref().map(|text| view! {
                <span class=classes.tile_value.clone() style=format!("font-size:{}px", tile.value_size)>{text.clone()}</span>
            }))}
        </div>
    }
}
