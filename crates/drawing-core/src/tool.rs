// SPDX-License-Identifier: MIT
//! The `Tool` registry: every drawing tool the keymap can pick.
//!
//! The 40 tools are those of `joseph-terminal-keymap`'s `DrawingTool`, in
//! the same (toolbar) order and with the same stable action IDs
//! (`drawing.tool.<slug>`), less the keymap's XABCD, Elliott correction and
//! Elliott triangle, whose drawings this crate keeps opaque; a test checks
//! both lists stay in step. 37 of them create drawings; the eraser, the
//! quick measure and the zoom box are pointer modes that create none.
//!
//! Each drawing tool also has a *stored tool id*: the `tool_id` its
//! documents are written with. It is the id the Terminal already renders
//! for that tool (the command each keymap action runs, see
//! `ACTION_COMMANDS` in `terminal-shell/src/keymap.ts`), so drawings made by
//! this crate stay readable by today's Terminal.

/// A drawing tool or pointer mode, in toolbar order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Tool {
    /// Erases the drawing clicked (pointer mode).
    Eraser,
    /// A line through two points, optionally extended.
    TrendLine,
    /// A line from one point through another, extended past the second.
    Ray,
    /// A line through two points, extended both ways.
    ExtendedLine,
    /// A line with an arrowhead at the second point.
    Arrow,
    /// A horizontal line at a price across the pane.
    HorizontalLine,
    /// A horizontal line from a point to the right edge.
    HorizontalRay,
    /// A vertical line at a time across the pane.
    VerticalLine,
    /// A horizontal and a vertical line through a point.
    CrossLine,
    /// A trend line and a parallel line through a third point.
    ParallelChannel,
    /// A linear regression of closes between two times with deviation lines.
    RegressionTrend,
    /// A trend line and a flat line over the same span.
    FlatTopBottom,
    /// Fibonacci retracement levels between two points.
    FibRetracement,
    /// Trend-based Fibonacci extension levels from three points.
    FibExtension,
    /// Vertical lines at Fibonacci multiples of a bar span.
    FibTimeZone,
    /// Andrews' pitchfork (original, Schiff or modified Schiff).
    Pitchfork,
    /// An open polyline placed click by click.
    Path,
    /// A triangle from three points.
    Triangle,
    /// The ABCD harmonic pattern.
    Abcd,
    /// Head and shoulders: seven points, the neckline and its target.
    HeadShoulders,
    /// An Elliott impulse: the start and waves 1 to 5.
    ElliottImpulse,
    /// A long position: entry, target and stop with sizing.
    LongPosition,
    /// A short position: entry, target and stop with sizing.
    ShortPosition,
    /// An anchored VWAP, computed by the `builtin:anchored_vwap` study.
    AnchoredVwap,
    /// A volume profile over a fixed time range (computed by a study).
    FixedRangeVolumeProfile,
    /// A volume profile from an anchor to the last bar (computed by a study).
    AnchoredVolumeProfile,
    /// A price span measurement.
    PriceRange,
    /// A time span measurement.
    DateRange,
    /// A combined time and price span measurement.
    DatePriceRange,
    /// An axis-aligned rectangle from two corners.
    Rectangle,
    /// An axis-aligned ellipse inscribed in a two-corner box.
    Ellipse,
    /// A freehand stroke.
    Brush,
    /// A wide translucent freehand stroke.
    Highlighter,
    /// A text label anchored at its top-left corner.
    Text,
    /// Text in a bubble pointing at a spot.
    Callout,
    /// A bubble showing the price at a spot.
    PriceLabel,
    /// An upward arrow mark below a point.
    ArrowUp,
    /// A downward arrow mark above a point.
    ArrowDown,
    /// A temporary measurement between two points (pointer mode).
    Measure,
    /// Drags a range to zoom into it (pointer mode).
    Zoom,
}

/// Where a tool sits in the drawing toolbar.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ToolGroup {
    /// Pointer modes (eraser, measure, zoom).
    Cursor,
    /// Lines and channels.
    Lines,
    /// Fibonacci tools and pitchforks.
    Fibonacci,
    /// Chart patterns and waves.
    Patterns,
    /// Position planning and measurements.
    Forecasting,
    /// Study-backed volume and regression tools.
    Studies,
    /// Shapes and brushes.
    Shapes,
    /// Text and marks.
    Annotation,
}

/// How a drawing is placed with the pointer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Placement {
    /// A pointer mode: it places nothing.
    None,
    /// Pressed, dragged and released (two points, not saved).
    Drag,
    /// A fixed number of clicks.
    Clicks(u8),
    /// Clicks until a double-click, at least `min` and at most `max`.
    MultiClick {
        /// Fewest points that make a drawing.
        min: u8,
        /// Most points kept (the contract's anchor limit).
        max: u8,
    },
    /// Sampled while the button is held, at least `min` and at most `max`.
    Freehand {
        /// Fewest points that make a drawing.
        min: u8,
        /// Most points kept (the contract's anchor limit).
        max: u8,
    },
}

/// The most anchors a stored drawing may have (contract `maxItems`).
pub const MAX_ANCHORS: usize = 64;

/// The static description of a tool.
#[derive(Clone, Copy, Debug)]
struct Spec {
    /// The keymap action ID, `drawing.tool.<slug>`.
    id: &'static str,
    /// The English display title.
    title: &'static str,
    /// The toolbar group.
    group: ToolGroup,
    /// How it is placed.
    placement: Placement,
    /// The stored tool id of its documents, for drawing tools.
    stored: Option<&'static str>,
}

impl Tool {
    /// Lists every tool in toolbar order (the keymap's order).
    pub const ALL: [Tool; 40] = {
        use Tool::*;
        [
            Eraser,
            TrendLine,
            Ray,
            ExtendedLine,
            Arrow,
            HorizontalLine,
            HorizontalRay,
            VerticalLine,
            CrossLine,
            ParallelChannel,
            RegressionTrend,
            FlatTopBottom,
            FibRetracement,
            FibExtension,
            FibTimeZone,
            Pitchfork,
            Path,
            Triangle,
            Abcd,
            HeadShoulders,
            ElliottImpulse,
            LongPosition,
            ShortPosition,
            AnchoredVwap,
            FixedRangeVolumeProfile,
            AnchoredVolumeProfile,
            PriceRange,
            DateRange,
            DatePriceRange,
            Rectangle,
            Ellipse,
            Brush,
            Highlighter,
            Text,
            Callout,
            PriceLabel,
            ArrowUp,
            ArrowDown,
            Measure,
            Zoom,
        ]
    };

    /// Returns the static description of `self`.
    const fn spec(self) -> Spec {
        use Placement::{Clicks, Drag, Freehand, MultiClick};
        use Tool::*;
        use ToolGroup::*;
        /// Builds a [`Spec`] from its five parts.
        const fn s(
            id: &'static str,
            title: &'static str,
            group: ToolGroup,
            placement: Placement,
            stored: Option<&'static str>,
        ) -> Spec {
            Spec {
                id,
                title,
                group,
                placement,
                stored,
            }
        }
        /// Sixty-four, the contract anchor limit, as a placement bound.
        const MAX: u8 = MAX_ANCHORS as u8;
        match self {
            Eraser => s(
                "drawing.tool.eraser",
                "Eraser",
                Cursor,
                Placement::None,
                None,
            ),
            TrendLine => s(
                "drawing.tool.trendline",
                "Trend line",
                Lines,
                Clicks(2),
                Some("trendline"),
            ),
            Ray => s("drawing.tool.ray", "Ray", Lines, Clicks(2), Some("ray")),
            ExtendedLine => s(
                "drawing.tool.extended-line",
                "Extended line",
                Lines,
                Clicks(2),
                Some("extended-line"),
            ),
            Arrow => s(
                "drawing.tool.arrow",
                "Arrow",
                Lines,
                Clicks(2),
                Some("arrow"),
            ),
            HorizontalLine => s(
                "drawing.tool.horizontal-line",
                "Horizontal line",
                Lines,
                Clicks(1),
                Some("horizontal-line"),
            ),
            HorizontalRay => s(
                "drawing.tool.horizontal-ray",
                "Horizontal ray",
                Lines,
                Clicks(1),
                Some("horizontal-ray"),
            ),
            VerticalLine => s(
                "drawing.tool.vertical-line",
                "Vertical line",
                Lines,
                Clicks(1),
                Some("vertical-line"),
            ),
            CrossLine => s(
                "drawing.tool.cross-line",
                "Cross line",
                Lines,
                Clicks(1),
                Some("reference.cross-line"),
            ),
            ParallelChannel => s(
                "drawing.tool.parallel-channel",
                "Parallel channel",
                Lines,
                Clicks(3),
                Some("parallel-channel"),
            ),
            RegressionTrend => s(
                "drawing.tool.regression-trend",
                "Regression trend",
                Studies,
                Clicks(2),
                Some("regression-channel"),
            ),
            FlatTopBottom => s(
                "drawing.tool.flat-top-bottom",
                "Flat top/bottom",
                Lines,
                Clicks(3),
                Some("reference.flat-top-bottom"),
            ),
            FibRetracement => s(
                "drawing.tool.fib-retracement",
                "Fib retracement",
                Fibonacci,
                Clicks(2),
                Some("fib-retracement"),
            ),
            FibExtension => s(
                "drawing.tool.fib-extension",
                "Trend-based Fib extension",
                Fibonacci,
                Clicks(3),
                Some("fib-extension"),
            ),
            FibTimeZone => s(
                "drawing.tool.fib-time-zone",
                "Fib time zone",
                Fibonacci,
                Clicks(2),
                Some("fib-time-zones"),
            ),
            Pitchfork => s(
                "drawing.tool.pitchfork",
                "Pitchfork",
                Fibonacci,
                Clicks(3),
                Some("pitchfork"),
            ),
            Path => s(
                "drawing.tool.path",
                "Path",
                Shapes,
                MultiClick { min: 2, max: MAX },
                Some("polyline"),
            ),
            Triangle => s(
                "drawing.tool.triangle",
                "Triangle",
                Shapes,
                Clicks(3),
                Some("triangle"),
            ),
            Abcd => s(
                "drawing.tool.abcd",
                "ABCD pattern",
                Patterns,
                Clicks(4),
                Some("abcd-pattern"),
            ),
            HeadShoulders => s(
                "drawing.tool.head-shoulders",
                "Head and shoulders",
                Patterns,
                Clicks(7),
                Some("head-and-shoulders"),
            ),
            ElliottImpulse => s(
                "drawing.tool.elliott-impulse",
                "Elliott impulse wave",
                Patterns,
                Clicks(6),
                Some("elliott-impulse"),
            ),
            LongPosition => s(
                "drawing.tool.long-position",
                "Long position",
                Forecasting,
                Clicks(1),
                Some("long-position"),
            ),
            ShortPosition => s(
                "drawing.tool.short-position",
                "Short position",
                Forecasting,
                Clicks(1),
                Some("short-position"),
            ),
            AnchoredVwap => s(
                "drawing.tool.anchored-vwap",
                "Anchored VWAP",
                Studies,
                Clicks(1),
                Some("anchored-vwap"),
            ),
            FixedRangeVolumeProfile => s(
                "drawing.tool.fixed-range-volume-profile",
                "Fixed range volume profile",
                Studies,
                Clicks(2),
                Some("reference.fixed-range-volume-profile"),
            ),
            AnchoredVolumeProfile => s(
                "drawing.tool.anchored-volume-profile",
                "Anchored volume profile",
                Studies,
                Clicks(1),
                Some("reference.anchored-volume-profile"),
            ),
            PriceRange => s(
                "drawing.tool.price-range",
                "Price range",
                Forecasting,
                Clicks(2),
                Some("price-range"),
            ),
            DateRange => s(
                "drawing.tool.date-range",
                "Date range",
                Forecasting,
                Clicks(2),
                Some("reference.date-range"),
            ),
            DatePriceRange => s(
                "drawing.tool.date-price-range",
                "Date and price range",
                Forecasting,
                Clicks(2),
                Some("reference.date-and-price-range"),
            ),
            Rectangle => s(
                "drawing.tool.rectangle",
                "Rectangle",
                Shapes,
                Clicks(2),
                Some("rectangle"),
            ),
            Ellipse => s(
                "drawing.tool.ellipse",
                "Ellipse",
                Shapes,
                Clicks(2),
                Some("ellipse"),
            ),
            Brush => s(
                "drawing.tool.brush",
                "Brush",
                Shapes,
                Freehand { min: 2, max: MAX },
                Some("brush"),
            ),
            Highlighter => s(
                "drawing.tool.highlighter",
                "Highlighter",
                Shapes,
                Freehand { min: 2, max: MAX },
                Some("reference.highlighter"),
            ),
            Text => s(
                "drawing.tool.text",
                "Text",
                Annotation,
                Clicks(1),
                Some("text"),
            ),
            Callout => s(
                "drawing.tool.callout",
                "Callout",
                Annotation,
                Clicks(2),
                Some("reference.callout"),
            ),
            PriceLabel => s(
                "drawing.tool.price-label",
                "Price label",
                Annotation,
                Clicks(1),
                Some("reference.price-label"),
            ),
            ArrowUp => s(
                "drawing.tool.arrow-up",
                "Arrow up",
                Annotation,
                Clicks(1),
                Some("reference.arrow-mark-up"),
            ),
            ArrowDown => s(
                "drawing.tool.arrow-down",
                "Arrow down",
                Annotation,
                Clicks(1),
                Some("reference.arrow-mark-down"),
            ),
            Measure => s("drawing.tool.measure", "Measure", Cursor, Drag, None),
            Zoom => s("drawing.tool.zoom", "Zoom in", Cursor, Drag, None),
        }
    }

    /// Returns the stable keymap action ID, `drawing.tool.<slug>`.
    pub const fn id(self) -> &'static str {
        self.spec().id
    }

    /// Returns the English display title.
    pub const fn title(self) -> &'static str {
        self.spec().title
    }

    /// Returns the toolbar group.
    pub const fn group(self) -> ToolGroup {
        self.spec().group
    }

    /// Returns how the tool is placed.
    pub const fn placement(self) -> Placement {
        self.spec().placement
    }

    /// Returns the `tool_id` new documents of this tool are stored with, or
    /// `None` for pointer modes.
    pub const fn stored_tool_id(self) -> Option<&'static str> {
        self.spec().stored
    }

    /// Returns whether the tool creates saved drawings.
    pub const fn is_drawing(self) -> bool {
        self.spec().stored.is_some()
    }

    /// Returns the fewest and most anchors a stored drawing of this tool
    /// has: positions are placed with one click and stored as entry, target
    /// and stop; pointer modes have none.
    pub const fn anchor_range(self) -> (usize, usize) {
        match self {
            Tool::LongPosition | Tool::ShortPosition => (3, 3),
            _ => match self.placement() {
                Placement::None | Placement::Drag => (0, 0),
                Placement::Clicks(n) => (n as usize, n as usize),
                Placement::MultiClick { min, max } | Placement::Freehand { min, max } => {
                    (min as usize, max as usize)
                }
            },
        }
    }

    /// Returns whether a drawing of this tool may have `count` anchors.
    pub const fn accepts_anchor_count(self, count: usize) -> bool {
        let (min, max) = self.anchor_range();
        count >= min && count <= max && count > 0
    }

    /// Returns whether the tool shows text the user types (text, callout).
    pub const fn is_text(self) -> bool {
        matches!(self, Tool::Text | Tool::Callout)
    }

    /// Returns whether the tool has a level list (Fibonacci, pitchfork).
    pub const fn has_levels(self) -> bool {
        matches!(
            self,
            Tool::FibRetracement | Tool::FibExtension | Tool::FibTimeZone | Tool::Pitchfork
        )
    }

    /// Returns the tool whose keymap action ID is `id`.
    pub fn from_id(id: &str) -> Option<Tool> {
        Tool::ALL.into_iter().find(|tool| tool.id() == id)
    }

    /// Returns the drawing tool whose stored tool id is `tool_id`.
    pub fn from_stored_tool_id(tool_id: &str) -> Option<Tool> {
        Tool::ALL
            .into_iter()
            .find(|tool| tool.stored_tool_id() == Some(tool_id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// IDs and stored tool ids are unique, and lookups invert them.
    #[test]
    fn ids_are_unique_and_invertible() {
        let mut ids = std::collections::HashSet::new();
        let mut stored = std::collections::HashSet::new();
        for tool in Tool::ALL {
            assert!(ids.insert(tool.id()), "{tool:?}");
            assert_eq!(Tool::from_id(tool.id()), Some(tool));
            if let Some(id) = tool.stored_tool_id() {
                assert!(stored.insert(id), "{tool:?}");
                assert_eq!(Tool::from_stored_tool_id(id), Some(tool));
            }
        }
        assert_eq!(Tool::ALL.iter().filter(|t| t.is_drawing()).count(), 37);
    }

    /// Anchor counts follow the placement, positions store three anchors.
    #[test]
    fn anchor_ranges() {
        assert_eq!(Tool::HeadShoulders.anchor_range(), (7, 7));
        assert_eq!(Tool::LongPosition.anchor_range(), (3, 3));
        assert_eq!(Tool::Path.anchor_range(), (2, MAX_ANCHORS));
        assert!(!Tool::Measure.accepts_anchor_count(2));
        assert!(Tool::Brush.accepts_anchor_count(64));
        assert!(!Tool::Brush.accepts_anchor_count(65));
    }
}
