// SPDX-License-Identifier: AGPL-3.0-only
//! Per-tool pixel geometry, handles, hit-testing and handle drags.
//!
//! [`geometry`] turns a drawing into renderer-neutral [`Primitive`]s for one
//! [`Viewport`]; a renderer strokes and fills them with the drawing's
//! [`crate::style::Style`]. [`handles`] lists the drag handles,
//! [`hit_test`] finds the handle or body under the pointer within a
//! [`Tolerance`], and [`move_handle`] applies a handle drag in data space.
//! Hit-testing uses the same primitives that are drawn, so what is hit is
//! what is seen.

use rust_decimal::Decimal;

use crate::anchor::Anchor;
use crate::drawing::{Drawing, f64_of};
use crate::geom::{
    Point, Rect, distance_to_ellipse, distance_to_polyline, distance_to_segment, ellipse_ratio,
    extend_line, point_in_polygon,
};
use crate::measure::{self, ELLIOTT_LABELS, Side};
use crate::study::StudyOutput;
use crate::tool::Tool;
use crate::transform::Viewport;

/// What a primitive is part of, so a renderer can style it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Role {
    /// The drawing's main stroke.
    Main,
    /// A dashed helper (median, neckline, connectors, the A–B guide).
    Guide,
    /// Level `n` of the tool's level list (as shown, lowest first).
    Level(usize),
    /// A filled area in the fill color.
    Fill,
    /// A position's profit zone.
    Target,
    /// A position's loss zone.
    Stop,
    /// A value computed by a study (VWAP line, regression, profile rows).
    Study,
    /// A wide translucent highlighter stroke.
    Highlight,
}

/// How a label sits relative to its point.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Align {
    /// The point is the label's top-left corner.
    TopLeft,
    /// The label is centered above the point.
    Above,
    /// The label is centered below the point.
    Below,
    /// The label starts right of the point, vertically centered.
    Right,
    /// The label is centered on the point.
    Center,
}

/// A renderer-neutral drawing primitive in CSS pixels.
#[derive(Clone, Debug, PartialEq)]
pub enum Primitive {
    /// A straight segment.
    Segment {
        /// Start.
        a: Point,
        /// End.
        b: Point,
        /// What it is.
        role: Role,
    },
    /// Connected segments, closed back to the start when `closed`.
    Polyline {
        /// Vertices.
        points: Vec<Point>,
        /// Whether the last vertex joins the first.
        closed: bool,
        /// What it is.
        role: Role,
    },
    /// A filled polygon (not stroked).
    Area {
        /// Vertices.
        points: Vec<Point>,
        /// What it is.
        role: Role,
    },
    /// An axis-aligned ellipse, filled when `filled`.
    Ellipse {
        /// Center.
        center: Point,
        /// Horizontal radius.
        rx: f64,
        /// Vertical radius.
        ry: f64,
        /// Whether the inside is filled.
        filled: bool,
    },
    /// Text at a point.
    Label {
        /// Anchor point of the text.
        at: Point,
        /// The text (may span lines).
        text: String,
        /// How it sits at `at`.
        align: Align,
        /// Font size in pixels.
        font_px: f64,
        /// Whether it is drawn in a bubble (callout, price label).
        bubble: bool,
    },
    /// An arrow mark pointing at `at` from below (`up`) or above.
    Mark {
        /// The marked point.
        at: Point,
        /// Whether it points up.
        up: bool,
    },
}

/// Radius of an arrow mark's hit area, in pixels.
pub const MARK_RADIUS_PX: f64 = 12.0;

/// Width of an average glyph per pixel of font size, for label boxes.
const GLYPH_WIDTH: f64 = 0.6;

/// Line height per pixel of font size.
const LINE_HEIGHT: f64 = 1.25;

/// Padding around label text, in pixels.
const LABEL_PAD: f64 = 4.0;

impl Primitive {
    /// Returns the box of a label primitive.
    fn label_box(at: Point, text: &str, align: Align, font_px: f64) -> Rect {
        let lines = text.lines().count().max(1) as f64;
        let chars = text.lines().map(|l| l.chars().count()).max().unwrap_or(0) as f64;
        let (w, h) = (
            chars * font_px * GLYPH_WIDTH + 2.0 * LABEL_PAD,
            lines * font_px * LINE_HEIGHT + 2.0 * LABEL_PAD,
        );
        let (left, top) = match align {
            Align::TopLeft => (at.x, at.y),
            Align::Above => (at.x - w / 2.0, at.y - h - LABEL_PAD),
            Align::Below => (at.x - w / 2.0, at.y + LABEL_PAD),
            Align::Right => (at.x + LABEL_PAD, at.y - h / 2.0),
            Align::Center => (at.x - w / 2.0, at.y - h / 2.0),
        };
        Rect {
            left,
            top,
            right: left + w,
            bottom: top + h,
        }
    }

    /// Returns whether `p` touches the primitive: strokes within `reach`
    /// pixels, areas and filled ellipses inside, labels inside their box,
    /// marks within [`MARK_RADIUS_PX`].
    pub fn hits(&self, p: Point, reach: f64) -> bool {
        match self {
            Primitive::Segment { a, b, .. } => distance_to_segment(p, *a, *b) <= reach,
            Primitive::Polyline { points, closed, .. } => {
                distance_to_polyline(p, points, *closed) <= reach
            }
            Primitive::Area { points, .. } => point_in_polygon(p, points),
            Primitive::Ellipse {
                center,
                rx,
                ry,
                filled,
            } => {
                distance_to_ellipse(p, *center, *rx, *ry) <= reach
                    || (*filled && ellipse_ratio(p, *center, *rx, *ry) <= 1.0)
            }
            Primitive::Label {
                at,
                text,
                align,
                font_px,
                ..
            } => Primitive::label_box(*at, text, *align, *font_px)
                .expand(2.0)
                .contains(p),
            Primitive::Mark { at, .. } => at.distance(p) <= MARK_RADIUS_PX + reach / 2.0,
        }
    }
}

/// The drawn form of one drawing.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Geometry {
    /// Primitives in paint order.
    pub primitives: Vec<Primitive>,
}

impl Geometry {
    /// Adds a segment.
    fn segment(&mut self, a: Point, b: Point, role: Role) {
        self.primitives.push(Primitive::Segment { a, b, role });
    }

    /// Adds a polyline.
    fn polyline(&mut self, points: Vec<Point>, closed: bool, role: Role) {
        self.primitives.push(Primitive::Polyline {
            points,
            closed,
            role,
        });
    }

    /// Adds a filled area.
    fn area(&mut self, points: Vec<Point>, role: Role) {
        self.primitives.push(Primitive::Area { points, role });
    }

    /// Adds a label.
    fn label(&mut self, at: Point, text: String, align: Align, font_px: f64, bubble: bool) {
        self.primitives.push(Primitive::Label {
            at,
            text,
            align,
            font_px,
            bubble,
        });
    }
}

/// Inputs beyond the drawing and viewport.
#[derive(Clone, Copy, Debug, Default)]
pub struct Context<'a> {
    /// The computed values of a study-backed drawing, when available.
    pub study: Option<&'a StudyOutput>,
    /// The instrument tick, for level and label rounding.
    pub tick: Option<Decimal>,
}

/// How close the pointer must be, in CSS pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tolerance {
    /// Reach of strokes, added to half the stroke width.
    pub line_px: f64,
    /// Reach of handles.
    pub handle_px: f64,
}

impl Default for Tolerance {
    /// Returns OpenTern's reach: 7 px for lines, 8 px for handles.
    fn default() -> Self {
        Tolerance {
            line_px: 7.0,
            handle_px: 8.0,
        }
    }
}

/// What part of a drawing is under the pointer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Hit {
    /// Drag handle `index` (see [`handles`]).
    Handle(usize),
    /// The body: dragging translates the whole drawing.
    Body,
}

/// What dragging a handle changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HandleKind {
    /// Moves anchor `n` in time and price.
    Point(usize),
    /// Moves a price only (horizontal lines, levels, a channel's width).
    Price,
    /// Moves a time only (vertical lines, a position's right edge).
    Time,
}

/// A drag handle.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Handle {
    /// Its index, as [`Hit::Handle`] and [`move_handle`] take.
    pub index: usize,
    /// Where it is drawn.
    pub at: Point,
    /// What dragging it changes.
    pub kind: HandleKind,
}

/// Returns the y of the line through `a` and `b` at `x` (`a.y` when
/// vertical).
fn y_on_line(a: Point, b: Point, x: f64) -> f64 {
    if (b.x - a.x).abs() < 1e-9 {
        a.y
    } else {
        a.y + (b.y - a.y) * (x - a.x) / (b.x - a.x)
    }
}

/// Returns the pitchfork median start for `fork` from the first two points.
fn fork_start(fork: crate::style::Fork, a: Point, b: Point) -> Point {
    match fork {
        crate::style::Fork::Original => a,
        crate::style::Fork::Schiff => Point::new(a.x, (a.y + b.y) / 2.0),
        crate::style::Fork::ModifiedSchiff => a.midpoint(b),
    }
}

/// Returns the far end of the ray from `from` along `dir`, past the right
/// edge of `bounds` (or `from` when `dir` has no rightward part).
fn ray_to_right(from: Point, dir: (f64, f64), bounds: Rect) -> Point {
    if dir.0.abs() < 1e-9 {
        return from;
    }
    let k = ((bounds.right + 10.0 - from.x) / dir.0).max(0.0);
    from.offset(dir.0 * k, dir.1 * k)
}

/// Returns the y pixel of the exact `price`, if it can be shown.
fn price_y(view: &Viewport, price: Decimal) -> Option<f64> {
    view.price.y(f64_of(price))
}

/// Returns the drawn form of `drawing` on `view`, or `None` when it is
/// hidden or an anchor cannot be placed (for example a non-positive price
/// on a log scale).
pub fn geometry(drawing: &Drawing, view: &Viewport, ctx: &Context<'_>) -> Option<Geometry> {
    if !drawing.visible {
        return None;
    }
    let pts = view.points(&drawing.anchors)?;
    let bounds = view.bounds();
    let style = &drawing.style;
    let filled = style.fill_color.is_some();
    let font = style.font_px();
    let mut g = Geometry::default();
    use Tool::*;
    match (drawing.tool, pts.as_slice()) {
        (TrendLine | Arrow, [a, b]) => {
            let (s, e) = extend_line(*a, *b, style.extends_left(), style.extends_right(), bounds);
            g.segment(s, e, Role::Main);
            if drawing.tool == Arrow {
                arrowhead(&mut g, *a, *b);
            }
            if drawing.settings.stats && style.labels() {
                let stats = measure::range(
                    &drawing.anchors[0],
                    &drawing.anchors[1],
                    &view.time,
                    ctx.tick,
                );
                g.label(
                    *b,
                    format!(
                        "{} ({}%), {} bars",
                        stats.price_change, stats.percent_change, stats.bars
                    ),
                    Align::Right,
                    font,
                    true,
                );
            }
        }
        (Ray, [a, b]) => {
            let (s, e) = extend_line(*a, *b, false, true, bounds);
            g.segment(s, e, Role::Main);
        }
        (ExtendedLine, [a, b]) => {
            let (s, e) = extend_line(*a, *b, true, true, bounds);
            g.segment(s, e, Role::Main);
        }
        (HorizontalLine, [a]) => {
            g.segment(
                Point::new(bounds.left, a.y),
                Point::new(bounds.right, a.y),
                Role::Main,
            );
            if style.labels() {
                g.label(
                    Point::new(bounds.right, a.y),
                    drawing.anchors[0].price.to_string(),
                    Align::Above,
                    font,
                    false,
                );
            }
        }
        (HorizontalRay, [a]) => {
            g.segment(*a, Point::new(bounds.right, a.y), Role::Main);
        }
        (VerticalLine, [a]) => {
            g.segment(
                Point::new(a.x, bounds.top),
                Point::new(a.x, bounds.bottom),
                Role::Main,
            );
        }
        (CrossLine, [a]) => {
            g.segment(
                Point::new(bounds.left, a.y),
                Point::new(bounds.right, a.y),
                Role::Main,
            );
            g.segment(
                Point::new(a.x, bounds.top),
                Point::new(a.x, bounds.bottom),
                Role::Main,
            );
        }
        (ParallelChannel, [a, b, c]) => {
            let off = c.y - y_on_line(*a, *b, c.x);
            let (a2, b2) = (a.offset(0.0, off), b.offset(0.0, off));
            let (back, forward) = (style.extends_left(), style.extends_right());
            let (s1, e1) = extend_line(*a, *b, back, forward, bounds);
            let (s2, e2) = extend_line(a2, b2, back, forward, bounds);
            if filled {
                g.area(vec![s1, e1, e2, s2], Role::Fill);
            }
            g.segment(s1, e1, Role::Main);
            g.segment(s2, e2, Role::Main);
            let (sm, em) = extend_line(
                a.offset(0.0, off / 2.0),
                b.offset(0.0, off / 2.0),
                back,
                forward,
                bounds,
            );
            g.segment(sm, em, Role::Guide);
        }
        (FlatTopBottom, [a, b, c]) => {
            let (fa, fb) = (Point::new(a.x, c.y), Point::new(b.x, c.y));
            if filled {
                g.area(vec![*a, *b, fb, fa], Role::Fill);
            }
            g.segment(*a, *b, Role::Main);
            g.segment(fa, fb, Role::Main);
        }
        (RegressionTrend, [a, b]) => match ctx.study {
            Some(StudyOutput::Regression {
                start_ms,
                end_ms,
                start_price,
                end_price,
                offset,
            }) => {
                let (x0, x1) = (view.time.x(*start_ms), view.time.x(*end_ms));
                let line = |shift: f64| {
                    Some((
                        Point::new(x0, view.price.y(start_price + shift)?),
                        Point::new(x1, view.price.y(end_price + shift)?),
                    ))
                };
                let (up, mid, low) = (line(*offset)?, line(0.0)?, line(-offset)?);
                let ext = |(s, e): (Point, Point)| {
                    extend_line(s, e, false, style.extends_right(), bounds)
                };
                let (up, mid, low) = (ext(up), ext(mid), ext(low));
                if filled {
                    g.area(vec![up.0, up.1, low.1, low.0], Role::Fill);
                }
                g.segment(up.0, up.1, Role::Study);
                g.segment(mid.0, mid.1, Role::Study);
                g.segment(low.0, low.1, Role::Study);
            }
            _ => g.segment(*a, *b, Role::Guide),
        },
        (FibRetracement, [a, b]) => {
            let levels = drawing.settings.shown_levels(drawing.tool);
            let prices = measure::fib_retracement(
                &drawing.anchors[0],
                &drawing.anchors[1],
                &levels,
                ctx.tick,
            );
            let (x0, mut x1) = (a.x.min(b.x), a.x.max(b.x));
            if style.extends_right() {
                x1 = bounds.right;
            }
            level_lines(&mut g, view, &prices, x0, x1, style.labels(), font);
            g.segment(*a, *b, Role::Guide);
        }
        (FibExtension, [a, b, c]) => {
            let levels = drawing.settings.shown_levels(drawing.tool);
            let prices = measure::fib_extension(
                &drawing.anchors[0],
                &drawing.anchors[1],
                &drawing.anchors[2],
                &levels,
                ctx.tick,
            );
            let x1 = if style.extends_right() {
                bounds.right
            } else {
                c.x + (b.x - a.x).abs().max(40.0)
            };
            level_lines(&mut g, view, &prices, c.x, x1, style.labels(), font);
            g.polyline(vec![*a, *b, *c], false, Role::Guide);
        }
        (FibTimeZone, [a, b]) => {
            let levels = drawing.settings.shown_levels(drawing.tool);
            let times = measure::fib_time_zones(
                &drawing.anchors[0],
                &drawing.anchors[1],
                &levels,
                &view.time,
            );
            for (i, time) in times.into_iter().enumerate() {
                let x = view.time.x(time);
                g.segment(
                    Point::new(x, bounds.top),
                    Point::new(x, bounds.bottom),
                    Role::Level(i),
                );
            }
            g.segment(*a, *b, Role::Guide);
        }
        (Pitchfork, [a, b, c]) => {
            let start = fork_start(drawing.settings.fork, *a, *b);
            let mid = b.midpoint(*c);
            let dir = (mid.x - start.x, mid.y - start.y);
            let levels = drawing.settings.shown_levels(drawing.tool);
            let mut outer: Option<(Point, Point)> = None;
            for (i, level) in levels.iter().enumerate() {
                let v = f64_of(level.value);
                for tine in [mid.lerp(*b, v), mid.lerp(*c, v)] {
                    g.segment(tine, ray_to_right(tine, dir, bounds), Role::Level(i));
                }
                outer = Some((mid.lerp(*b, v), mid.lerp(*c, v)));
            }
            if let (true, Some((ob, oc))) = (filled, outer) {
                g.area(
                    vec![
                        ob,
                        ray_to_right(ob, dir, bounds),
                        ray_to_right(oc, dir, bounds),
                        oc,
                    ],
                    Role::Fill,
                );
            }
            g.segment(start, ray_to_right(mid, dir, bounds), Role::Main);
            g.segment(*b, *c, Role::Main);
        }
        (Path | Brush, points) => g.polyline(points.to_vec(), false, Role::Main),
        (Highlighter, points) => g.polyline(points.to_vec(), false, Role::Highlight),
        (Triangle, [a, b, c]) => {
            if filled {
                g.area(vec![*a, *b, *c], Role::Fill);
            }
            g.polyline(vec![*a, *b, *c], true, Role::Main);
        }
        (Rectangle, [a, b]) => {
            let corners = Rect::from_corners(*a, *b).corners().to_vec();
            if filled {
                g.area(corners.clone(), Role::Fill);
            }
            g.polyline(corners, true, Role::Main);
            if let Some(text) = drawing.text.as_ref().filter(|t| !t.is_empty()) {
                let r = Rect::from_corners(*a, *b);
                g.label(
                    Point::new(r.left, r.top),
                    text.clone(),
                    Align::TopLeft,
                    font,
                    false,
                );
            }
        }
        (Ellipse, [a, b]) => {
            let r = Rect::from_corners(*a, *b);
            g.primitives.push(Primitive::Ellipse {
                center: r.center(),
                rx: (r.right - r.left) / 2.0,
                ry: (r.bottom - r.top) / 2.0,
                filled,
            });
        }
        (Abcd, [a, b, c, d]) => {
            g.polyline(vec![*a, *b, *c, *d], false, Role::Main);
            g.segment(*a, *c, Role::Guide);
            g.segment(*b, *d, Role::Guide);
            if style.labels() {
                for (p, name) in [(a, "A"), (b, "B"), (c, "C"), (d, "D")] {
                    g.label(*p, name.into(), Align::Above, font, false);
                }
                if let Some(r) = measure::abcd(&drawing.anchors) {
                    if let Some(v) = r.bc_ab {
                        g.label(a.midpoint(*c), v.to_string(), Align::Center, font, true);
                    }
                    if let Some(v) = r.cd_bc {
                        g.label(b.midpoint(*d), v.to_string(), Align::Center, font, true);
                    }
                }
            }
        }
        (HeadShoulders, points @ [p0, _, p2, _, p4, _, p6]) => {
            if filled {
                g.area(points.to_vec(), Role::Fill);
            }
            g.polyline(points.to_vec(), false, Role::Main);
            let neck = (
                Point::new(p0.x, y_on_line(*p2, *p4, p0.x)),
                Point::new(p6.x, y_on_line(*p2, *p4, p6.x)),
            );
            g.segment(neck.0, neck.1, Role::Guide);
            if style.labels() {
                for (i, name) in [(1, "Left shoulder"), (3, "Head"), (5, "Right shoulder")] {
                    g.label(points[i], name.into(), Align::Above, font, false);
                }
                if let Some(levels) = measure::head_shoulders(&drawing.anchors)
                    && let Some(y) = price_y(view, levels.target)
                {
                    g.segment(neck.1, Point::new(neck.1.x, y), Role::Guide);
                }
            }
        }
        (ElliottImpulse, points) => {
            g.polyline(points.to_vec(), false, Role::Main);
            if style.labels() {
                for (i, (p, name)) in points.iter().zip(ELLIOTT_LABELS).enumerate().skip(1) {
                    let align = if i % 2 == 1 {
                        Align::Above
                    } else {
                        Align::Below
                    };
                    g.label(*p, format!("({name})"), align, font, false);
                }
            }
        }
        (LongPosition | ShortPosition, [entry, target, stop]) => {
            let (x0, x1) = (entry.x, target.x.max(entry.x + 4.0));
            let zone = |y1: f64, y2: f64| {
                vec![
                    Point::new(x0, y1),
                    Point::new(x1, y1),
                    Point::new(x1, y2),
                    Point::new(x0, y2),
                ]
            };
            g.area(zone(entry.y, target.y), Role::Target);
            g.area(zone(entry.y, stop.y), Role::Stop);
            g.segment(Point::new(x0, entry.y), Point::new(x1, entry.y), Role::Main);
            if style.labels() {
                let side = if drawing.tool == LongPosition {
                    Side::Long
                } else {
                    Side::Short
                };
                let [e, t, s] = [0, 1, 2].map(|i| drawing.anchors[i].price);
                let m = measure::position(side, e, t, s, &drawing.settings.sizing());
                let ratio = m
                    .risk_reward
                    .map_or_else(|| "-".to_owned(), |r| r.to_string());
                let qty = m.quantity.map_or_else(|| "-".to_owned(), |q| q.to_string());
                g.label(
                    Point::new((x0 + x1) / 2.0, entry.y),
                    format!("R/R {ratio}, qty {qty}"),
                    Align::Center,
                    font,
                    true,
                );
            }
        }
        (PriceRange | DateRange | DatePriceRange, [a, b]) => {
            let r = Rect::from_corners(*a, *b);
            if filled {
                g.area(r.corners().to_vec(), Role::Fill);
            }
            let mid = r.center();
            if drawing.tool != DateRange {
                g.segment(Point::new(mid.x, a.y), Point::new(mid.x, b.y), Role::Main);
                arrowhead(&mut g, Point::new(mid.x, a.y), Point::new(mid.x, b.y));
            }
            if drawing.tool != PriceRange {
                g.segment(Point::new(a.x, mid.y), Point::new(b.x, mid.y), Role::Main);
                arrowhead(&mut g, Point::new(a.x, mid.y), Point::new(b.x, mid.y));
            }
            if style.labels() {
                let stats = measure::range(
                    &drawing.anchors[0],
                    &drawing.anchors[1],
                    &view.time,
                    ctx.tick,
                );
                let text = match drawing.tool {
                    PriceRange => format!("{} ({}%)", stats.price_change, stats.percent_change),
                    DateRange => format!("{} bars", stats.bars),
                    _ => format!(
                        "{} ({}%), {} bars",
                        stats.price_change, stats.percent_change, stats.bars
                    ),
                };
                g.label(Point::new(mid.x, r.bottom), text, Align::Below, font, true);
            }
        }
        (AnchoredVwap, [a]) => match ctx.study {
            Some(StudyOutput::Line(values)) => {
                let points: Vec<Point> = values
                    .iter()
                    .filter_map(|(t, v)| Some(Point::new(view.time.x(*t), view.price.y(*v)?)))
                    .collect();
                g.polyline(points, false, Role::Study);
            }
            _ => g.segment(
                Point::new(a.x, bounds.top),
                Point::new(a.x, bounds.bottom),
                Role::Guide,
            ),
        },
        (FixedRangeVolumeProfile | AnchoredVolumeProfile, anchors) => {
            let x_start = anchors.first()?.x;
            match ctx.study {
                Some(StudyOutput::Profile {
                    start_ms,
                    end_ms,
                    rows,
                }) => {
                    let (x0, x1) = (view.time.x(*start_ms), view.time.x(*end_ms));
                    let largest = rows
                        .iter()
                        .map(|r| r.up_volume + r.down_volume)
                        .fold(0.0, f64::max);
                    let width = (x1 - x0).abs() * 0.3;
                    for row in rows {
                        let total = row.up_volume + row.down_volume;
                        let (Some(top), Some(bottom)) =
                            (view.price.y(row.high), view.price.y(row.low))
                        else {
                            continue;
                        };
                        let w = if largest > 0.0 {
                            width * total / largest
                        } else {
                            0.0
                        };
                        g.area(
                            Rect {
                                left: x0.min(x1),
                                top,
                                right: x0.min(x1) + w,
                                bottom,
                            }
                            .corners()
                            .to_vec(),
                            Role::Study,
                        );
                    }
                    if let (Some(lo), Some(hi)) = (rows.first(), rows.last())
                        && let (Some(top), Some(bottom)) =
                            (view.price.y(hi.high), view.price.y(lo.low))
                    {
                        let r = Rect {
                            left: x0.min(x1),
                            top,
                            right: x0.max(x1),
                            bottom,
                        };
                        g.polyline(r.corners().to_vec(), true, Role::Guide);
                    }
                }
                _ => {
                    let x_end = anchors.get(1).map_or(bounds.right, |p| p.x);
                    for x in [x_start, x_end] {
                        g.segment(
                            Point::new(x, bounds.top),
                            Point::new(x, bounds.bottom),
                            Role::Guide,
                        );
                    }
                }
            }
        }
        (Text, [a]) => g.label(
            *a,
            drawing.text.clone().unwrap_or_default(),
            Align::TopLeft,
            font,
            false,
        ),
        (Callout, [spot, bubble]) => {
            g.segment(*spot, *bubble, Role::Main);
            g.label(
                *bubble,
                drawing.text.clone().unwrap_or_default(),
                Align::Center,
                font,
                true,
            );
        }
        (PriceLabel, [a]) => {
            let price = match ctx.tick {
                Some(tick) => crate::transform::round_to_tick(drawing.anchors[0].price, tick),
                None => drawing.anchors[0].price,
            };
            g.label(*a, price.to_string(), Align::Above, font, true);
        }
        (ArrowUp, [a]) => g.primitives.push(Primitive::Mark { at: *a, up: true }),
        (ArrowDown, [a]) => g.primitives.push(Primitive::Mark { at: *a, up: false }),
        _ => return None,
    }
    if let (Some(text), true) = (
        drawing.text.as_ref().filter(|t| !t.is_empty()),
        carries_line_text(drawing.tool),
    ) {
        if let [a, b, ..] = pts.as_slice() {
            g.label(a.midpoint(*b), text.clone(), Align::Above, font, false);
        } else if let [a] = pts.as_slice() {
            g.label(*a, text.clone(), Align::Above, font, false);
        }
    }
    Some(g)
}

/// Returns whether `tool` shows its optional text along its line.
fn carries_line_text(tool: Tool) -> bool {
    use Tool::*;
    matches!(
        tool,
        TrendLine
            | Ray
            | ExtendedLine
            | Arrow
            | HorizontalLine
            | HorizontalRay
            | VerticalLine
            | CrossLine
            | ParallelChannel
    )
}

/// Adds an arrowhead at `b` for the segment from `a`.
fn arrowhead(g: &mut Geometry, a: Point, b: Point) {
    let (dx, dy) = (b.x - a.x, b.y - a.y);
    let length = dx.hypot(dy);
    if length < 1e-9 {
        return;
    }
    let (ux, uy) = (dx / length, dy / length);
    let size = 10.0_f64.min(length);
    for side in [-1.0, 1.0] {
        let tip = b.offset(
            -ux * size - side * uy * size * 0.5,
            -uy * size + side * ux * size * 0.5,
        );
        g.segment(b, tip, Role::Main);
    }
}

/// Adds the horizontal level lines from `x0` to `x1`, with labels.
fn level_lines(
    g: &mut Geometry,
    view: &Viewport,
    prices: &[measure::LevelPrice],
    x0: f64,
    x1: f64,
    labels: bool,
    font: f64,
) {
    for (i, level) in prices.iter().enumerate() {
        let Some(y) = price_y(view, level.price) else {
            continue;
        };
        g.segment(Point::new(x0, y), Point::new(x1, y), Role::Level(i));
        if labels {
            g.label(
                Point::new(x0, y),
                format!("{} ({})", level.level.value, level.price),
                Align::Above,
                font,
                false,
            );
        }
    }
}

/// Returns the drag handles of `drawing` on `view` (none when hidden or
/// unplaceable). Handle indexes are those [`move_handle`] takes.
pub fn handles(drawing: &Drawing, view: &Viewport, ctx: &Context<'_>) -> Vec<Handle> {
    if !drawing.visible {
        return Vec::new();
    }
    let Some(pts) = view.points(&drawing.anchors) else {
        return Vec::new();
    };
    let bounds = view.bounds();
    let point = |index: usize, at: Point| Handle {
        index,
        at,
        kind: HandleKind::Point(index),
    };
    let each = || pts.iter().enumerate().map(|(i, p)| point(i, *p)).collect();
    use Tool::*;
    match (drawing.tool, pts.as_slice()) {
        (HorizontalLine, [a]) => vec![Handle {
            index: 0,
            at: Point::new(bounds.center().x, a.y),
            kind: HandleKind::Price,
        }],
        (VerticalLine, [a]) => vec![Handle {
            index: 0,
            at: Point::new(a.x, bounds.center().y),
            kind: HandleKind::Time,
        }],
        (ParallelChannel, [a, b, c]) => {
            let off = c.y - y_on_line(*a, *b, c.x);
            vec![
                point(0, *a),
                point(1, *b),
                Handle {
                    index: 2,
                    at: a.midpoint(*b).offset(0.0, off),
                    kind: HandleKind::Price,
                },
            ]
        }
        (FlatTopBottom, [a, b, c]) => vec![
            point(0, *a),
            point(1, *b),
            Handle {
                index: 2,
                at: Point::new((a.x + b.x) / 2.0, c.y),
                kind: HandleKind::Price,
            },
        ],
        (Rectangle | Ellipse, [a, b]) => {
            let mid = a.midpoint(*b);
            let side = |index, at, kind| Handle { index, at, kind };
            vec![
                point(0, *a),
                point(1, *b),
                side(2, Point::new(b.x, a.y), HandleKind::Point(2)),
                side(3, Point::new(a.x, b.y), HandleKind::Point(3)),
                side(4, Point::new(mid.x, a.y), HandleKind::Price),
                side(5, Point::new(b.x, mid.y), HandleKind::Time),
                side(6, Point::new(mid.x, b.y), HandleKind::Price),
                side(7, Point::new(a.x, mid.y), HandleKind::Time),
            ]
        }
        (LongPosition | ShortPosition, [entry, target, stop]) => vec![
            point(0, *entry),
            Handle {
                index: 1,
                at: Point::new(entry.x, target.y),
                kind: HandleKind::Price,
            },
            Handle {
                index: 2,
                at: Point::new(entry.x, stop.y),
                kind: HandleKind::Price,
            },
            Handle {
                index: 3,
                at: Point::new(target.x, entry.y),
                kind: HandleKind::Time,
            },
        ],
        (Brush | Highlighter, [first, ..]) => vec![point(0, *first)],
        (AnchoredVwap, [a]) => {
            let at = match ctx.study {
                Some(StudyOutput::Line(values)) => values
                    .first()
                    .and_then(|(t, v)| Some(Point::new(view.time.x(*t), view.price.y(*v)?)))
                    .unwrap_or(*a),
                _ => *a,
            };
            vec![Handle {
                index: 0,
                at,
                kind: HandleKind::Time,
            }]
        }
        (FixedRangeVolumeProfile | AnchoredVolumeProfile | RegressionTrend, _) => pts
            .iter()
            .enumerate()
            .map(|(i, p)| Handle {
                index: i,
                at: *p,
                kind: HandleKind::Time,
            })
            .collect(),
        _ => each(),
    }
}

/// Returns the handle or body of `drawing` under `p` on `view` within
/// `tolerance` (handles first), or `None` when it is hidden or missed.
pub fn hit_test(
    drawing: &Drawing,
    view: &Viewport,
    ctx: &Context<'_>,
    p: Point,
    tolerance: Tolerance,
) -> Option<Hit> {
    if !drawing.visible {
        return None;
    }
    if let Some(handle) = handles(drawing, view, ctx)
        .into_iter()
        .filter(|h| h.at.distance(p) <= tolerance.handle_px)
        .min_by(|a, b| a.at.distance(p).total_cmp(&b.at.distance(p)))
    {
        return Some(Hit::Handle(handle.index));
    }
    let reach = tolerance.line_px + f64::from(drawing.style.line_width) / 2.0;
    geometry(drawing, view, ctx)?
        .primitives
        .iter()
        .any(|primitive| match primitive {
            // Fills hit only for filled drawings; zones always.
            Primitive::Area { role, .. } => {
                *role != Role::Fill || drawing.style.fill_color.is_some()
            }
            _ => true,
        } && primitive.hits(p, reach))
        .then_some(Hit::Body)
}

/// Returns `anchors` of a `tool` drawing after dragging handle `index` to
/// `to` (in data space), or `None` for an index the tool does not have.
/// Positions keep target and stop at the right edge's time; rectangle and
/// ellipse corners move a time and a price, their sides one; channel and
/// flat-line handles move a price only.
pub fn move_handle(
    tool: Tool,
    anchors: &[Anchor],
    index: usize,
    to: Anchor,
) -> Option<Vec<Anchor>> {
    let mut out = anchors.to_vec();
    use Tool::*;
    match (tool, index) {
        (HorizontalLine, 0) => out.first_mut()?.price = to.price,
        (VerticalLine | AnchoredVwap, 0) => out.first_mut()?.time_ms = to.time_ms,
        (FixedRangeVolumeProfile | AnchoredVolumeProfile | RegressionTrend, i) => {
            out.get_mut(i)?.time_ms = to.time_ms;
        }
        (ParallelChannel, 2) if out.len() == 3 => {
            // The middle handle of the second line sets the width: the
            // third point keeps its time, its price moves by the drag.
            let mid = measure::line_price_at(&out[0], &out[1], to.time_ms);
            let third = measure::line_price_at(&out[0], &out[1], out[2].time_ms);
            out[2].price = third + (to.price - mid);
        }
        (FlatTopBottom, 2) if out.len() == 3 => out[2].price = to.price,
        (Rectangle | Ellipse, i) if out.len() == 2 => match i {
            0 => out[0] = to,
            1 => out[1] = to,
            2 => (out[1].time_ms, out[0].price) = (to.time_ms, to.price),
            3 => (out[0].time_ms, out[1].price) = (to.time_ms, to.price),
            4 => out[0].price = to.price,
            5 => out[1].time_ms = to.time_ms,
            6 => out[1].price = to.price,
            7 => out[0].time_ms = to.time_ms,
            _ => return None,
        },
        (LongPosition | ShortPosition, i) if out.len() == 3 => match i {
            0 => {
                let shift = to.time_ms - out[0].time_ms;
                out[0] = to;
                out[1].time_ms += shift;
                out[2].time_ms += shift;
            }
            1 => out[1].price = to.price,
            2 => out[2].price = to.price,
            3 => {
                out[1].time_ms = to.time_ms;
                out[2].time_ms = to.time_ms;
            }
            _ => return None,
        },
        (_, i) => *out.get_mut(i)? = to,
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drawing::ObjectId;
    use crate::style::{Color, Fork};
    use crate::transform::{PriceAxis, PriceScaleMode, TimeAxis};

    /// Returns a 1000 × 500 px view: one minute per 10 px from time 0, and
    /// price 0 at the bottom to 100 at the top (5 px per unit).
    fn view() -> Viewport {
        let time = TimeAxis::linear(0, 60_000, 0.0, 10.0).unwrap();
        let price = PriceAxis::new(0.0, 100.0, 500.0, PriceScaleMode::Linear).unwrap();
        Viewport::new(time, price, 1000.0).unwrap()
    }

    /// Returns the anchor at x `x` and y `y` of [`view`].
    fn at(x: i64, y: i64) -> Anchor {
        Anchor::new(x * 6_000, Decimal::from(100 - y / 5))
    }

    /// Returns a drawing of `tool` on the given pixel points.
    fn drawing(tool: Tool, points: &[(i64, i64)]) -> Drawing {
        let anchors = points.iter().map(|&(x, y)| at(x, y)).collect();
        Drawing::new(ObjectId::from("g"), tool, anchors, "mock:perp:BTCUSD", 0)
            .unwrap_or_else(|| panic!("{tool:?} rejects {} anchors", points.len()))
    }

    /// Returns what is under `(x, y)` with the default tolerance.
    fn hit(d: &Drawing, x: f64, y: f64) -> Option<Hit> {
        hit_test(
            d,
            &view(),
            &Context::default(),
            Point::new(x, y),
            Tolerance::default(),
        )
    }

    /// The anchors every drawing tool is tested with, by tool.
    fn sample(tool: Tool) -> Vec<(i64, i64)> {
        use Tool::*;
        match tool {
            HorizontalLine
            | HorizontalRay
            | VerticalLine
            | CrossLine
            | Text
            | PriceLabel
            | ArrowUp
            | ArrowDown
            | AnchoredVwap
            | AnchoredVolumeProfile => vec![(200, 250)],
            LongPosition => vec![(200, 250), (400, 150), (400, 300)],
            ShortPosition => vec![(200, 250), (400, 350), (400, 200)],
            ParallelChannel | FlatTopBottom | FibExtension | Pitchfork | Triangle => {
                vec![(200, 300), (400, 200), (300, 400)]
            }
            Abcd => vec![(100, 400), (200, 200), (300, 300), (400, 100)],
            HeadShoulders => vec![
                (100, 400),
                (200, 250),
                (250, 300),
                (300, 150),
                (350, 300),
                (400, 250),
                (500, 400),
            ],
            ElliottImpulse => vec![
                (100, 400),
                (200, 300),
                (250, 350),
                (350, 150),
                (400, 250),
                (500, 100),
            ],
            Path | Brush | Highlighter => vec![(100, 100), (200, 200), (300, 100)],
            _ => vec![(200, 300), (400, 200)],
        }
    }

    /// Every drawing tool draws, lists handles that hit as handles, and
    /// moving any handle keeps a valid anchor count.
    #[test]
    fn every_tool_has_geometry_handles_and_hits() {
        let v = view();
        for tool in Tool::ALL.into_iter().filter(|t| t.is_drawing()) {
            let mut d = drawing(tool, &sample(tool));
            d.text = Some("note".into());
            let geo = geometry(&d, &v, &Context::default()).unwrap();
            assert!(!geo.primitives.is_empty(), "{tool:?}");
            let hs = handles(&d, &v, &Context::default());
            assert!(!hs.is_empty(), "{tool:?}");
            for h in &hs {
                assert_eq!(
                    hit(&d, h.at.x, h.at.y),
                    Some(Hit::Handle(h.index)),
                    "{tool:?} {h:?}"
                );
                let moved = move_handle(tool, &d.anchors, h.index, at(10, 10)).unwrap();
                assert!(tool.accepts_anchor_count(moved.len()), "{tool:?}");
            }
            assert_eq!(hit(&d, 990.0, 5.0), None, "{tool:?} hits an empty corner");
            assert_eq!(
                move_handle(tool, &d.anchors, 99, at(0, 0)),
                None,
                "{tool:?}"
            );
            d.visible = false;
            assert!(geometry(&d, &v, &Context::default()).is_none());
            assert_eq!(hit(&d, hs[0].at.x, hs[0].at.y), None);
        }
    }

    /// Lines hit within tolerance plus half the width, and extensions
    /// follow the style.
    #[test]
    fn line_tolerances() {
        let mut line = drawing(Tool::TrendLine, &[(200, 300), (400, 300)]);
        assert_eq!(hit(&line, 300.0, 307.0), Some(Hit::Body));
        assert_eq!(hit(&line, 300.0, 309.5), None);
        line.style.line_width = 6;
        assert_eq!(hit(&line, 300.0, 309.5), Some(Hit::Body));
        assert_eq!(hit(&line, 600.0, 300.0), None);
        line.style.extend_right = Some(true);
        assert_eq!(hit(&line, 600.0, 300.0), Some(Hit::Body));
        assert_eq!(hit(&line, 100.0, 300.0), None);
        let ray = drawing(Tool::Ray, &[(400, 300), (200, 300)]);
        assert_eq!(hit(&ray, 100.0, 300.0), Some(Hit::Body));
        assert_eq!(hit(&ray, 600.0, 300.0), None);
        let extended = drawing(Tool::ExtendedLine, &[(200, 300), (400, 300)]);
        assert_eq!(hit(&extended, 5.0, 300.0), Some(Hit::Body));
        let horizontal = drawing(Tool::HorizontalLine, &[(200, 300)]);
        assert_eq!(hit(&horizontal, 900.0, 303.0), Some(Hit::Body));
        let hray = drawing(Tool::HorizontalRay, &[(200, 300)]);
        assert_eq!(hit(&hray, 100.0, 300.0), None);
        let cross = drawing(Tool::CrossLine, &[(200, 300)]);
        assert_eq!(hit(&cross, 200.0, 50.0), Some(Hit::Body));
        assert_eq!(hit(&cross, 50.0, 300.0), Some(Hit::Body));
    }

    /// Shapes hit inside only when filled; outlines always.
    #[test]
    fn shape_fills() {
        let mut rect = drawing(Tool::Rectangle, &[(200, 200), (400, 300)]);
        assert!(rect.style.fill_color.is_some());
        assert_eq!(hit(&rect, 300.0, 250.0), Some(Hit::Body));
        rect.style.fill_color = None;
        assert_eq!(hit(&rect, 300.0, 250.0), None);
        assert_eq!(hit(&rect, 300.0, 202.0), Some(Hit::Handle(4)));
        assert_eq!(hit(&rect, 250.0, 200.0), Some(Hit::Body));
        let mut ellipse = drawing(Tool::Ellipse, &[(200, 200), (400, 300)]);
        ellipse.style.fill_color = None;
        assert_eq!(hit(&ellipse, 300.0, 250.0), None);
        assert_eq!(hit(&ellipse, 370.0, 285.0), Some(Hit::Body));
        let triangle = drawing(Tool::Triangle, &[(200, 300), (400, 300), (300, 200)]);
        assert_eq!(hit(&triangle, 300.0, 280.0), Some(Hit::Body));
        let mut colored = triangle.clone();
        colored.style.fill_color = Some(Color::rgb(0xffffff));
        assert_eq!(hit(&colored, 300.0, 280.0), Some(Hit::Body));
    }

    /// Fib retracement levels sit at exact prices; the time zones at
    /// Fibonacci bar multiples.
    #[test]
    fn fibonacci_geometry() {
        let fib = drawing(Tool::FibRetracement, &[(200, 400), (400, 100)]);
        let geo = geometry(&fib, &view(), &Context::default()).unwrap();
        let level_ys: Vec<f64> = geo
            .primitives
            .iter()
            .filter_map(|p| match p {
                Primitive::Segment {
                    a,
                    role: Role::Level(_),
                    ..
                } => Some(a.y),
                _ => None,
            })
            .collect();
        // Price 20 → 80: level 0 at 80 (y 100), 0.5 at 50 (y 250), 1 at 20.
        assert_eq!(level_ys.len(), 7);
        assert!((level_ys[0] - 100.0).abs() < 1e-9);
        assert!((level_ys[3] - 250.0).abs() < 1e-9);
        assert!((level_ys[6] - 400.0).abs() < 1e-9);
        assert_eq!(hit(&fib, 300.0, 250.0), Some(Hit::Body));
        let zones = drawing(Tool::FibTimeZone, &[(100, 250), (120, 250)]);
        let xs: Vec<f64> = geometry(&zones, &view(), &Context::default())
            .unwrap()
            .primitives
            .iter()
            .filter_map(|p| match p {
                Primitive::Segment {
                    a,
                    role: Role::Level(_),
                    ..
                } => Some(a.x),
                _ => None,
            })
            .collect();
        assert_eq!(&xs[..6], &[100.0, 120.0, 140.0, 160.0, 200.0, 260.0]);
    }

    /// Pitchfork kinds move the median's start; the channel's third handle
    /// sets its width.
    #[test]
    fn pitchfork_and_channel() {
        let mut fork = drawing(Tool::Pitchfork, &[(100, 300), (300, 200), (300, 400)]);
        let median = |d: &Drawing| {
            geometry(d, &view(), &Context::default())
                .unwrap()
                .primitives
                .iter()
                .find_map(|p| match p {
                    Primitive::Segment {
                        a,
                        role: Role::Main,
                        ..
                    } => Some(*a),
                    _ => None,
                })
                .unwrap()
        };
        assert_eq!(median(&fork), Point::new(100.0, 300.0));
        fork.settings.fork = Fork::Schiff;
        assert_eq!(median(&fork), Point::new(100.0, 250.0));
        fork.settings.fork = Fork::ModifiedSchiff;
        assert_eq!(median(&fork), Point::new(200.0, 250.0));
        let channel = drawing(Tool::ParallelChannel, &[(200, 300), (400, 300), (300, 400)]);
        assert_eq!(hit(&channel, 350.0, 330.0), None);
        assert_eq!(hit(&channel, 350.0, 350.0), Some(Hit::Body));
        let moved = move_handle(Tool::ParallelChannel, &channel.anchors, 2, at(250, 450)).unwrap();
        assert_eq!(moved[2].price, Decimal::from(10));
        assert_eq!(moved[2].time_ms, channel.anchors[2].time_ms);
    }

    /// Positions drag as OpenTern's: the entry shifts the edge, the edge
    /// moves both right points' time, target and stop move price only.
    #[test]
    fn position_handles() {
        let long = drawing(Tool::LongPosition, &sample(Tool::LongPosition));
        let a = &long.anchors;
        let moved = move_handle(Tool::LongPosition, a, 0, at(210, 240)).unwrap();
        assert_eq!(
            moved[1].time_ms - moved[0].time_ms,
            a[1].time_ms - a[0].time_ms
        );
        let edge = move_handle(Tool::LongPosition, a, 3, at(500, 0)).unwrap();
        assert_eq!((edge[1].time_ms, edge[2].time_ms), (3_000_000, 3_000_000));
        let target = move_handle(Tool::LongPosition, a, 1, at(0, 100)).unwrap();
        assert_eq!(target[1], Anchor::new(a[1].time_ms, Decimal::from(80)));
        assert_eq!(hit(&long, 300.0, 200.0), Some(Hit::Body));
        assert_eq!(hit(&long, 300.0, 330.0), None);
    }

    /// Study tools draw computed values when the host provides them.
    #[test]
    fn study_outputs() {
        let vwap = drawing(Tool::AnchoredVwap, &[(200, 250)]);
        let output = StudyOutput::Line(vec![(1_200_000, 50.0), (1_800_000, 60.0)]);
        let ctx = Context {
            study: Some(&output),
            tick: None,
        };
        let point = Point::new(250.0, 225.0);
        let tol = Tolerance::default();
        assert_eq!(hit_test(&vwap, &view(), &ctx, point, tol), Some(Hit::Body));
        assert_eq!(
            hit_test(&vwap, &view(), &Context::default(), point, tol),
            None
        );
        let regression = drawing(Tool::RegressionTrend, &[(200, 300), (400, 300)]);
        let fit = StudyOutput::Regression {
            start_ms: 1_200_000,
            end_ms: 2_400_000,
            start_price: 40.0,
            end_price: 40.0,
            offset: 10.0,
        };
        let ctx = Context {
            study: Some(&fit),
            tick: None,
        };
        let geo = geometry(&regression, &view(), &ctx).unwrap();
        let study_lines = geo
            .primitives
            .iter()
            .filter(|p| {
                matches!(
                    p,
                    Primitive::Segment {
                        role: Role::Study,
                        ..
                    }
                )
            })
            .count();
        assert_eq!(study_lines, 3);
        assert_eq!(
            hit_test(&regression, &view(), &ctx, Point::new(300.0, 270.0), tol),
            Some(Hit::Body)
        );
    }

    /// Text tools hit their label box.
    #[test]
    fn text_boxes() {
        let mut text = drawing(Tool::Text, &[(200, 200)]);
        text.text = Some("Breakout\nretest".into());
        assert_eq!(hit(&text, 240.0, 230.0), Some(Hit::Body));
        assert_eq!(hit(&text, 240.0, 280.0), None);
        let up = drawing(Tool::ArrowUp, &[(200, 200)]);
        assert_eq!(hit(&up, 208.0, 205.0), Some(Hit::Body));
    }
}
