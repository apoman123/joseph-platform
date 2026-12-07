// Copyright (c) 2026 Ahaan Shah (Opentern original)
// Copyright 2026 apoman123 (port)
// SPDX-License-Identifier: MIT
//! What a script draws besides plots: labels, lines, boxes, tables, fills
//! between lines and polylines (Pine's drawing objects). Coordinates are
//! bars (index or time) and prices; the chart maps them to its pane.
//!
//! Ported from OpenTern `crates/series/src/drawings.rs` at commit
//! `3b1e4d7c026f587837fbf769f6d52d188d778bd6`. Changes: every type derives
//! serde so hosts can ship drawings as JSON; each object carries its heap
//! `id` (stable for the object's life, for incremental updates) and its
//! `force_overlay` flag, labels and boxes keep the text font, formatting and
//! wrap arguments OpenTern dropped, and every item is documented.

use serde::{Deserialize, Serialize};
use std::sync::Arc;

/// Where a drawing's x coordinates are measured.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum XLoc {
    /// Bar indexes (`xloc.bar_index`).
    BarIndex,
    /// Bar open times in UTC epoch milliseconds (`xloc.bar_time`).
    BarTime,
}

/// A `label.new` object.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Label {
    /// Heap id, stable while the label exists.
    pub id: u32,
    /// X coordinate, in `xloc` units; [`NO_X`] when `na`.
    pub x: i64,
    /// Price.
    pub y: f64,
    /// Unit of `x`.
    pub xloc: XLoc,
    /// "price", "abovebar" or "belowbar".
    pub yloc: Arc<str>,
    /// Text.
    pub text: Arc<str>,
    /// `label.style_*` without the prefix ("label_down", "none", …).
    pub style: Arc<str>,
    /// Background colour, 0xRRGGBBAA.
    pub color: u32,
    /// Text colour, 0xRRGGBBAA.
    pub textcolor: u32,
    /// "auto", "tiny", "small", "normal", "large", "huge", or points.
    pub size: Arc<str>,
    /// "left", "center" or "right".
    pub textalign: Arc<str>,
    /// Hover text.
    pub tooltip: Arc<str>,
    /// "default" or "monospace".
    pub text_font_family: Arc<str>,
    /// "none", "bold", "italic" or "bold_italic".
    pub text_formatting: Arc<str>,
    /// Painted on the main chart pane whatever pane the script is in.
    pub force_overlay: bool,
}

/// A `line.new` object.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Line {
    /// Heap id, stable while the line exists.
    pub id: u32,
    /// First point's x.
    pub x1: i64,
    /// First point's price.
    pub y1: f64,
    /// Second point's x.
    pub x2: i64,
    /// Second point's price.
    pub y2: f64,
    /// Unit of the x coordinates.
    pub xloc: XLoc,
    /// "none", "left", "right" or "both".
    pub extend: Arc<str>,
    /// Colour, 0xRRGGBBAA.
    pub color: u32,
    /// "solid", "dotted", "dashed", "arrow_left", "arrow_right" or "arrow_both".
    pub style: Arc<str>,
    /// Width in pixels.
    pub width: f64,
    /// Painted on the main chart pane whatever pane the script is in.
    pub force_overlay: bool,
}

/// A `box.new` object.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PineBox {
    /// Heap id, stable while the box exists.
    pub id: u32,
    /// Left x.
    pub left: i64,
    /// Top price.
    pub top: f64,
    /// Right x.
    pub right: i64,
    /// Bottom price.
    pub bottom: f64,
    /// Unit of the x coordinates.
    pub xloc: XLoc,
    /// Border colour.
    pub border_color: u32,
    /// Border width in pixels.
    pub border_width: f64,
    /// Border line style.
    pub border_style: Arc<str>,
    /// "none", "left", "right" or "both".
    pub extend: Arc<str>,
    /// Fill colour.
    pub bgcolor: u32,
    /// Text inside the box.
    pub text: Arc<str>,
    /// Text size.
    pub text_size: Arc<str>,
    /// Text colour.
    pub text_color: u32,
    /// Horizontal text alignment.
    pub text_halign: Arc<str>,
    /// Vertical text alignment.
    pub text_valign: Arc<str>,
    /// "auto" or "none".
    pub text_wrap: Arc<str>,
    /// "default" or "monospace".
    pub text_font_family: Arc<str>,
    /// "none", "bold", "italic" or "bold_italic".
    pub text_formatting: Arc<str>,
    /// Painted on the main chart pane whatever pane the script is in.
    pub force_overlay: bool,
}

/// One cell of a [`Table`].
#[derive(Clone, Debug, PartialEq, Default, Serialize, Deserialize)]
pub struct TableCell {
    /// Text.
    pub text: Arc<str>,
    /// Width in percent of the pane, 0 for automatic.
    pub width: f64,
    /// Height in percent of the pane, 0 for automatic.
    pub height: f64,
    /// Text colour.
    pub text_color: u32,
    /// Horizontal text alignment.
    pub text_halign: Arc<str>,
    /// Vertical text alignment.
    pub text_valign: Arc<str>,
    /// Text size.
    pub text_size: Arc<str>,
    /// Background colour.
    pub bgcolor: u32,
    /// Hover text.
    pub tooltip: Arc<str>,
    /// "default" or "monospace".
    pub text_font_family: Arc<str>,
    /// "none", "bold", "italic" or "bold_italic".
    pub text_formatting: Arc<str>,
}

/// A `table.new` object.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Table {
    /// Heap id, stable while the table exists.
    pub id: u32,
    /// "top_left", "middle_center", "bottom_right", …
    pub position: Arc<str>,
    /// Number of columns.
    pub columns: usize,
    /// Number of rows.
    pub rows: usize,
    /// Background colour.
    pub bgcolor: u32,
    /// Outer frame colour.
    pub frame_color: u32,
    /// Outer frame width.
    pub frame_width: f64,
    /// Cell border colour.
    pub border_color: u32,
    /// Cell border width.
    pub border_width: f64,
    /// Row-major cells, `columns * rows`.
    pub cells: Vec<TableCell>,
    /// Merged ranges: (col0, row0, col1, row1).
    pub merged: Vec<(usize, usize, usize, usize)>,
    /// Painted on the main chart pane whatever pane the script is in.
    pub force_overlay: bool,
}

/// A fill between two lines, resolved to their coordinates.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Linefill {
    /// Heap id, stable while the fill exists.
    pub id: u32,
    /// First line.
    pub a: Line,
    /// Second line.
    pub b: Line,
    /// Fill colour.
    pub color: u32,
}

/// A `polyline.new` object.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Polyline {
    /// Heap id, stable while the polyline exists.
    pub id: u32,
    /// Points as (x, price).
    pub points: Vec<(i64, f64)>,
    /// Unit of the x coordinates.
    pub xloc: XLoc,
    /// Drawn as a Catmull-Rom curve.
    pub curved: bool,
    /// The last point joins the first.
    pub closed: bool,
    /// Line colour.
    pub line_color: u32,
    /// Fill colour of a closed shape.
    pub fill_color: u32,
    /// Line style.
    pub line_style: Arc<str>,
    /// Line width.
    pub line_width: f64,
    /// Painted on the main chart pane whatever pane the script is in.
    pub force_overlay: bool,
}

/// Everything a script has drawn, oldest first.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Drawings {
    /// Labels.
    pub labels: Vec<Label>,
    /// Lines.
    pub lines: Vec<Line>,
    /// Boxes.
    pub boxes: Vec<PineBox>,
    /// Tables.
    pub tables: Vec<Table>,
    /// Line fills.
    pub linefills: Vec<Linefill>,
    /// Polylines.
    pub polylines: Vec<Polyline>,
}

/// An x coordinate that is `na`: the drawing is not shown.
pub const NO_X: i64 = i64::MIN;

impl Drawings {
    /// Returns whether nothing is drawn.
    pub fn is_empty(&self) -> bool {
        self.labels.is_empty()
            && self.lines.is_empty()
            && self.boxes.is_empty()
            && self.tables.is_empty()
            && self.linefills.is_empty()
            && self.polylines.is_empty()
    }

    /// Moves every x coordinate measured in bars by `k` (older bars arrived
    /// in front).
    pub fn shift_bars(&mut self, k: i64) {
        self.map_x(XLoc::BarIndex, |x| x + k);
    }

    /// Changes every x coordinate measured in time with `f`.
    pub fn map_times(&mut self, f: impl Fn(i64) -> i64) {
        self.map_x(XLoc::BarTime, f);
    }

    /// Applies `f` to every x coordinate measured in `unit`.
    fn map_x(&mut self, unit: XLoc, f: impl Fn(i64) -> i64) {
        let at = |x: &mut i64, loc: XLoc| {
            if loc == unit && *x != NO_X {
                *x = f(*x);
            }
        };
        let line = |l: &mut Line| {
            at(&mut l.x1, l.xloc);
            at(&mut l.x2, l.xloc);
        };
        self.labels.iter_mut().for_each(|l| at(&mut l.x, l.xloc));
        self.lines.iter_mut().for_each(line);
        self.linefills.iter_mut().for_each(|f| {
            line(&mut f.a);
            line(&mut f.b);
        });
        self.boxes.iter_mut().for_each(|b| {
            at(&mut b.left, b.xloc);
            at(&mut b.right, b.xloc);
        });
        for p in &mut self.polylines {
            let loc = p.xloc;
            p.points.iter_mut().for_each(|(x, _)| at(x, loc));
        }
    }
}
