// SPDX-License-Identifier: MIT
//! The registry of configurable actions and their default chords.
//!
//! There are 76 actions: 33 view and workspace actions and 43 drawing tools
//! (every tool but the cursor, which Esc selects). Each has a stable string
//! ID used in saved settings and by the Terminal's command registry, an
//! English display title, a [`Category`] and the default chord of the
//! OpenTern reference (`Action::all()` in `crates/app/src/keys.rs` at commit
//! 3b1e4d7c, which added the XABCD, Elliott correction and Elliott triangle
//! tools of v0.3.16 to the 73 actions of v0.3.15); 12 of the tools start
//! unbound.

use crate::chord::{Chord, Modifiers};
use crate::key::Key;

/// A group of actions as the settings sheet lists them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Category {
    /// Chart and app actions such as alerts, snapshots, undo and redo.
    General,
    /// Price scale modes.
    PriceScale,
    /// Workspaces and saved layouts.
    Workspaces,
    /// Moving between and maximizing the charts of a multi-chart layout.
    Charts,
    /// Picking a drawing tool.
    DrawingTools,
}

impl Category {
    /// Lists every category in sheet order.
    pub const ALL: [Category; 5] = [
        Category::General,
        Category::PriceScale,
        Category::Workspaces,
        Category::Charts,
        Category::DrawingTools,
    ];

    /// Returns the stable string ID of `self`.
    pub const fn id(self) -> &'static str {
        match self {
            Category::General => "general",
            Category::PriceScale => "price-scale",
            Category::Workspaces => "workspaces",
            Category::Charts => "charts",
            Category::DrawingTools => "drawing-tools",
        }
    }

    /// Returns the English display title of `self`.
    pub const fn title(self) -> &'static str {
        match self {
            Category::General => "General",
            Category::PriceScale => "Price scale",
            Category::Workspaces => "Workspaces and layouts",
            Category::Charts => "Charts",
            Category::DrawingTools => "Drawing tools",
        }
    }
}

/// A drawing tool that can be picked with a shortcut, in toolbar order.
///
/// The cursor is not listed: Esc on the chart returns to it and that key is
/// not configurable.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DrawingTool {
    /// Erases the drawing clicked.
    Eraser,
    /// A line through two points.
    TrendLine,
    /// A line from one point through another, extended one way.
    Ray,
    /// A line through two points, extended both ways.
    ExtendedLine,
    /// A line with an arrowhead.
    Arrow,
    /// A horizontal line at a price.
    HorizontalLine,
    /// A horizontal line from a point to the right.
    HorizontalRay,
    /// A vertical line at a time.
    VerticalLine,
    /// A horizontal and a vertical line through a point.
    CrossLine,
    /// Two parallel trend lines.
    ParallelChannel,
    /// A linear regression of closes with deviation bands.
    RegressionTrend,
    /// A trend line with a flat line over the same span.
    FlatTopBottom,
    /// Fibonacci retracement levels between two points.
    FibRetracement,
    /// Trend-based Fibonacci extension levels from three points.
    FibExtension,
    /// Vertical lines at Fibonacci multiples of a bar span.
    FibTimeZone,
    /// Andrews' pitchfork from three points.
    Pitchfork,
    /// A polyline of connected points.
    Path,
    /// A triangle from three points.
    Triangle,
    /// The ABCD harmonic pattern.
    Abcd,
    /// The XABCD harmonic pattern.
    Xabcd,
    /// The head and shoulders pattern with its neckline.
    HeadShoulders,
    /// An Elliott impulse wave labelled 1 to 5.
    ElliottImpulse,
    /// An Elliott correction wave labelled A to C.
    ElliottCorrection,
    /// An Elliott triangle wave labelled A to E.
    ElliottTriangle,
    /// A long position with target and stop.
    LongPosition,
    /// A short position with target and stop.
    ShortPosition,
    /// A volume-weighted average price from an anchor bar.
    AnchoredVwap,
    /// A volume profile over a fixed bar range.
    FixedRangeVolumeProfile,
    /// A volume profile from an anchor bar onward.
    AnchoredVolumeProfile,
    /// A price span measurement.
    PriceRange,
    /// A time span measurement.
    DateRange,
    /// A combined time and price span measurement.
    DatePriceRange,
    /// A rectangle.
    Rectangle,
    /// An ellipse.
    Ellipse,
    /// A freehand stroke.
    Brush,
    /// A wide translucent freehand stroke.
    Highlighter,
    /// A text label.
    Text,
    /// Text in a bubble pointing at a spot.
    Callout,
    /// A bubble showing the price at a spot.
    PriceLabel,
    /// An upward arrow mark.
    ArrowUp,
    /// A downward arrow mark.
    ArrowDown,
    /// A temporary measurement between two points (also Shift+drag).
    Measure,
    /// Drags a range to zoom into it.
    Zoom,
}

/// The static description of a drawing tool.
#[derive(Clone, Copy)]
struct ToolMeta {
    /// Holds the stable action ID, `drawing.tool.<slug>`.
    id: &'static str,
    /// Holds the OpenTern settings key, `tool:<Name>`.
    upstream_id: &'static str,
    /// Holds the English display title.
    title: &'static str,
    /// Holds the default chord, if the tool has one.
    default: Option<Chord>,
}

/// Returns `key` held with Alt as a default chord.
const fn alt(key: Key) -> Option<Chord> {
    Some(Chord::new(Modifiers::ALT, key))
}

/// Returns `key` held with Alt and Shift as a default chord.
const fn alt_shift(key: Key) -> Option<Chord> {
    Some(Chord::new(Modifiers::ALT_SHIFT, key))
}

/// Returns `key` held with the primary modifier as a default chord.
const fn primary(key: Key) -> Option<Chord> {
    Some(Chord::new(Modifiers::PRIMARY, key))
}

/// Returns `key` held with the primary modifier and Shift as a default chord.
const fn primary_shift(key: Key) -> Option<Chord> {
    Some(Chord::new(Modifiers::PRIMARY_SHIFT, key))
}

impl DrawingTool {
    /// Lists every configurable tool in toolbar order.
    pub const ALL: [DrawingTool; 43] = {
        use DrawingTool::*;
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
            Xabcd,
            HeadShoulders,
            ElliottImpulse,
            ElliottCorrection,
            ElliottTriangle,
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
    const fn meta(self) -> ToolMeta {
        use DrawingTool::*;
        /// Builds a [`ToolMeta`] from its four parts.
        const fn m(
            id: &'static str,
            upstream_id: &'static str,
            title: &'static str,
            default: Option<Chord>,
        ) -> ToolMeta {
            ToolMeta {
                id,
                upstream_id,
                title,
                default,
            }
        }
        match self {
            Eraser => m(
                "drawing.tool.eraser",
                "tool:Eraser",
                "Eraser",
                alt_shift(Key::E),
            ),
            TrendLine => m(
                "drawing.tool.trendline",
                "tool:TrendLine",
                "Trend line",
                alt(Key::T),
            ),
            Ray => m("drawing.tool.ray", "tool:Ray", "Ray", alt_shift(Key::Y)),
            ExtendedLine => m(
                "drawing.tool.extended-line",
                "tool:ExtendedLine",
                "Extended line",
                alt_shift(Key::X),
            ),
            Arrow => m(
                "drawing.tool.arrow",
                "tool:Arrow",
                "Arrow",
                alt_shift(Key::W),
            ),
            HorizontalLine => m(
                "drawing.tool.horizontal-line",
                "tool:HorizontalLine",
                "Horizontal line",
                alt(Key::H),
            ),
            HorizontalRay => m(
                "drawing.tool.horizontal-ray",
                "tool:HorizontalRay",
                "Horizontal ray",
                alt_shift(Key::H),
            ),
            VerticalLine => m(
                "drawing.tool.vertical-line",
                "tool:VerticalLine",
                "Vertical line",
                alt(Key::V),
            ),
            CrossLine => m(
                "drawing.tool.cross-line",
                "tool:CrossLine",
                "Cross line",
                alt(Key::C),
            ),
            ParallelChannel => m(
                "drawing.tool.parallel-channel",
                "tool:ParallelChannel",
                "Parallel channel",
                alt_shift(Key::C),
            ),
            RegressionTrend => m(
                "drawing.tool.regression-trend",
                "tool:RegressionTrend",
                "Regression trend",
                None,
            ),
            FlatTopBottom => m(
                "drawing.tool.flat-top-bottom",
                "tool:FlatTopBottom",
                "Flat top/bottom",
                None,
            ),
            FibRetracement => m(
                "drawing.tool.fib-retracement",
                "tool:FibRetracement",
                "Fib retracement",
                alt(Key::F),
            ),
            FibExtension => m(
                "drawing.tool.fib-extension",
                "tool:FibExtension",
                "Trend-based Fib extension",
                alt_shift(Key::F),
            ),
            FibTimeZone => m(
                "drawing.tool.fib-time-zone",
                "tool:FibTimeZone",
                "Fib time zone",
                None,
            ),
            Pitchfork => m(
                "drawing.tool.pitchfork",
                "tool:Pitchfork",
                "Pitchfork",
                alt_shift(Key::K),
            ),
            Path => m("drawing.tool.path", "tool:Path", "Path", alt_shift(Key::P)),
            Triangle => m(
                "drawing.tool.triangle",
                "tool:Triangle",
                "Triangle",
                alt_shift(Key::I),
            ),
            Abcd => m("drawing.tool.abcd", "tool:Abcd", "ABCD pattern", None),
            Xabcd => m("drawing.tool.xabcd", "tool:Xabcd", "XABCD pattern", None),
            HeadShoulders => m(
                "drawing.tool.head-shoulders",
                "tool:HeadShoulders",
                "Head and shoulders",
                None,
            ),
            ElliottImpulse => m(
                "drawing.tool.elliott-impulse",
                "tool:ElliottImpulse",
                "Elliott impulse wave",
                None,
            ),
            ElliottCorrection => m(
                "drawing.tool.elliott-correction",
                "tool:ElliottCorrection",
                "Elliott correction wave",
                None,
            ),
            ElliottTriangle => m(
                "drawing.tool.elliott-triangle",
                "tool:ElliottTriangle",
                "Elliott triangle wave",
                None,
            ),
            LongPosition => m(
                "drawing.tool.long-position",
                "tool:LongPosition",
                "Long position",
                alt_shift(Key::L),
            ),
            ShortPosition => m(
                "drawing.tool.short-position",
                "tool:ShortPosition",
                "Short position",
                alt_shift(Key::S),
            ),
            AnchoredVwap => m(
                "drawing.tool.anchored-vwap",
                "tool:AnchoredVwap",
                "Anchored VWAP",
                alt_shift(Key::V),
            ),
            FixedRangeVolumeProfile => m(
                "drawing.tool.fixed-range-volume-profile",
                "tool:FixedRangeVolumeProfile",
                "Fixed range volume profile",
                alt_shift(Key::G),
            ),
            AnchoredVolumeProfile => m(
                "drawing.tool.anchored-volume-profile",
                "tool:AnchoredVolumeProfile",
                "Anchored volume profile",
                alt_shift(Key::A),
            ),
            PriceRange => m(
                "drawing.tool.price-range",
                "tool:PriceRange",
                "Price range",
                alt_shift(Key::Q),
            ),
            DateRange => m(
                "drawing.tool.date-range",
                "tool:DateRange",
                "Date range",
                alt_shift(Key::D),
            ),
            DatePriceRange => m(
                "drawing.tool.date-price-range",
                "tool:DatePriceRange",
                "Date and price range",
                alt_shift(Key::J),
            ),
            Rectangle => m(
                "drawing.tool.rectangle",
                "tool:Rectangle",
                "Rectangle",
                alt_shift(Key::R),
            ),
            Ellipse => m(
                "drawing.tool.ellipse",
                "tool:Ellipse",
                "Ellipse",
                alt_shift(Key::O),
            ),
            Brush => m(
                "drawing.tool.brush",
                "tool:Brush",
                "Brush",
                alt_shift(Key::B),
            ),
            Highlighter => m(
                "drawing.tool.highlighter",
                "tool:Highlighter",
                "Highlighter",
                None,
            ),
            Text => m("drawing.tool.text", "tool:Text", "Text", alt_shift(Key::T)),
            Callout => m("drawing.tool.callout", "tool:Callout", "Callout", None),
            PriceLabel => m(
                "drawing.tool.price-label",
                "tool:PriceLabel",
                "Price label",
                None,
            ),
            ArrowUp => m(
                "drawing.tool.arrow-up",
                "tool:ArrowUp",
                "Arrow mark up",
                alt_shift(Key::U),
            ),
            ArrowDown => m(
                "drawing.tool.arrow-down",
                "tool:ArrowDown",
                "Arrow mark down",
                alt_shift(Key::N),
            ),
            Measure => m(
                "drawing.tool.measure",
                "tool:Measure",
                "Measure",
                alt_shift(Key::M),
            ),
            Zoom => m(
                "drawing.tool.zoom",
                "tool:Zoom",
                "Zoom in",
                alt_shift(Key::Z),
            ),
        }
    }

    /// Returns the English display title of `self`.
    pub const fn title(self) -> &'static str {
        self.meta().title
    }
}

/// A configurable action, identified in settings by [`ActionId::id`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ActionId {
    /// Opens the alert dialog for the active chart.
    Alert,
    /// Resets the active chart's view.
    ResetView,
    /// Saves a snapshot image of the chart.
    Snapshot,
    /// Adds the chart's symbol to the open watchlist.
    Watch,
    /// Opens or closes the market overview heatmap.
    Overview,
    /// Toggles full screen.
    FullScreen,
    /// Undoes the last drawing change.
    Undo,
    /// Redoes the last undone drawing change.
    Redo,
    /// Hides or shows all drawings.
    HideDrawings,
    /// Toggles the logarithmic price scale.
    LogScale,
    /// Toggles the percent price scale.
    PercentScale,
    /// Toggles the automatic price scale.
    AutoScale,
    /// Switches to the next workspace.
    NextWorkspace,
    /// Switches to the previous workspace.
    PrevWorkspace,
    /// Opens a new workspace.
    NewWorkspace,
    /// Closes the current workspace.
    CloseWorkspace,
    /// Reopens the most recently closed workspace.
    ReopenWorkspace,
    /// Switches to workspace 1.
    Workspace1,
    /// Switches to workspace 2.
    Workspace2,
    /// Switches to workspace 3.
    Workspace3,
    /// Switches to workspace 4.
    Workspace4,
    /// Switches to workspace 5.
    Workspace5,
    /// Switches to workspace 6.
    Workspace6,
    /// Switches to workspace 7.
    Workspace7,
    /// Switches to workspace 8.
    Workspace8,
    /// Switches to workspace 9.
    Workspace9,
    /// Opens the next saved layout.
    NextLayout,
    /// Opens the previous saved layout.
    PrevLayout,
    /// Activates the chart to the left of the active one.
    ChartLeft,
    /// Activates the chart to the right of the active one.
    ChartRight,
    /// Activates the chart above the active one.
    ChartUp,
    /// Activates the chart below the active one.
    ChartDown,
    /// Maximizes the active chart, or shows all charts again.
    MaximizeChart,
    /// Picks a drawing tool.
    Tool(DrawingTool),
}

/// The static description of a non-tool action.
#[derive(Clone, Copy)]
struct ActionMeta {
    /// Holds the stable action ID.
    id: &'static str,
    /// Holds the OpenTern settings key.
    upstream_id: &'static str,
    /// Holds the English display title.
    title: &'static str,
    /// Holds the settings sheet category.
    category: Category,
    /// Holds the default chord, if any.
    default: Option<Chord>,
}

impl ActionId {
    /// Lists every configurable action in sheet order: general, price
    /// scale, workspaces, charts, then the tools in toolbar order. When
    /// several default bindings could share a chord, earlier entries win.
    pub const ALL: [ActionId; 76] = {
        use ActionId::*;
        [
            Alert,
            ResetView,
            Snapshot,
            Watch,
            Overview,
            FullScreen,
            Undo,
            Redo,
            HideDrawings,
            LogScale,
            PercentScale,
            AutoScale,
            NextWorkspace,
            PrevWorkspace,
            NewWorkspace,
            CloseWorkspace,
            ReopenWorkspace,
            Workspace1,
            Workspace2,
            Workspace3,
            Workspace4,
            Workspace5,
            Workspace6,
            Workspace7,
            Workspace8,
            Workspace9,
            NextLayout,
            PrevLayout,
            ChartLeft,
            ChartRight,
            ChartUp,
            ChartDown,
            MaximizeChart,
            Tool(DrawingTool::Eraser),
            Tool(DrawingTool::TrendLine),
            Tool(DrawingTool::Ray),
            Tool(DrawingTool::ExtendedLine),
            Tool(DrawingTool::Arrow),
            Tool(DrawingTool::HorizontalLine),
            Tool(DrawingTool::HorizontalRay),
            Tool(DrawingTool::VerticalLine),
            Tool(DrawingTool::CrossLine),
            Tool(DrawingTool::ParallelChannel),
            Tool(DrawingTool::RegressionTrend),
            Tool(DrawingTool::FlatTopBottom),
            Tool(DrawingTool::FibRetracement),
            Tool(DrawingTool::FibExtension),
            Tool(DrawingTool::FibTimeZone),
            Tool(DrawingTool::Pitchfork),
            Tool(DrawingTool::Path),
            Tool(DrawingTool::Triangle),
            Tool(DrawingTool::Abcd),
            Tool(DrawingTool::Xabcd),
            Tool(DrawingTool::HeadShoulders),
            Tool(DrawingTool::ElliottImpulse),
            Tool(DrawingTool::ElliottCorrection),
            Tool(DrawingTool::ElliottTriangle),
            Tool(DrawingTool::LongPosition),
            Tool(DrawingTool::ShortPosition),
            Tool(DrawingTool::AnchoredVwap),
            Tool(DrawingTool::FixedRangeVolumeProfile),
            Tool(DrawingTool::AnchoredVolumeProfile),
            Tool(DrawingTool::PriceRange),
            Tool(DrawingTool::DateRange),
            Tool(DrawingTool::DatePriceRange),
            Tool(DrawingTool::Rectangle),
            Tool(DrawingTool::Ellipse),
            Tool(DrawingTool::Brush),
            Tool(DrawingTool::Highlighter),
            Tool(DrawingTool::Text),
            Tool(DrawingTool::Callout),
            Tool(DrawingTool::PriceLabel),
            Tool(DrawingTool::ArrowUp),
            Tool(DrawingTool::ArrowDown),
            Tool(DrawingTool::Measure),
            Tool(DrawingTool::Zoom),
        ]
    };

    /// Returns the static description of `self`, or `None` for a tool.
    const fn meta(self) -> Option<ActionMeta> {
        use ActionId::*;
        use Category::{Charts, General, PriceScale, Workspaces};
        /// Builds an [`ActionMeta`] from its five parts.
        const fn m(
            id: &'static str,
            upstream_id: &'static str,
            title: &'static str,
            category: Category,
            default: Option<Chord>,
        ) -> Option<ActionMeta> {
            Some(ActionMeta {
                id,
                upstream_id,
                title,
                category,
                default,
            })
        }
        match self {
            Alert => m(
                "alert.create",
                "Alert",
                "Create alert",
                General,
                alt(Key::A),
            ),
            ResetView => m(
                "chart.view.reset",
                "ResetView",
                "Reset chart view",
                General,
                alt(Key::R),
            ),
            Snapshot => m(
                "chart.snapshot",
                "Snapshot",
                "Save chart snapshot",
                General,
                alt(Key::S),
            ),
            Watch => m(
                "watchlist.add-symbol",
                "Watch",
                "Add symbol to watchlist",
                General,
                alt(Key::W),
            ),
            Overview => m(
                "market.overview.toggle",
                "Overview",
                "Market overview",
                General,
                alt(Key::M),
            ),
            FullScreen => m(
                "app.fullscreen.toggle",
                "FullScreen",
                "Full screen",
                General,
                Some(Chord::new(Modifiers::SHIFT, Key::F)),
            ),
            Undo => m("drawing.undo", "Undo", "Undo", General, primary(Key::Z)),
            Redo => m("drawing.redo", "Redo", "Redo", General, primary(Key::Y)),
            HideDrawings => m(
                "drawing.hide-all.toggle",
                "HideDrawings",
                "Hide all drawings",
                General,
                Some(Chord::new(Modifiers::PRIMARY_ALT, Key::H)),
            ),
            LogScale => m(
                "chart.scale.log",
                "LogScale",
                "Logarithmic scale",
                PriceScale,
                alt(Key::L),
            ),
            PercentScale => m(
                "chart.scale.percent",
                "PercentScale",
                "Percent scale",
                PriceScale,
                alt(Key::P),
            ),
            AutoScale => m(
                "chart.scale.auto",
                "AutoScale",
                "Auto scale",
                PriceScale,
                alt(Key::U),
            ),
            NextWorkspace => m(
                "workspace.next",
                "NextWorkspace",
                "Next workspace",
                Workspaces,
                primary(Key::Tab),
            ),
            PrevWorkspace => m(
                "workspace.previous",
                "PrevWorkspace",
                "Previous workspace",
                Workspaces,
                primary_shift(Key::Tab),
            ),
            NewWorkspace => m(
                "workspace.new",
                "NewWorkspace",
                "New workspace",
                Workspaces,
                primary(Key::T),
            ),
            CloseWorkspace => m(
                "workspace.close",
                "CloseWorkspace",
                "Close workspace",
                Workspaces,
                primary(Key::W),
            ),
            ReopenWorkspace => m(
                "workspace.reopen",
                "ReopenWorkspace",
                "Reopen closed workspace",
                Workspaces,
                primary_shift(Key::T),
            ),
            Workspace1 => m(
                "workspace.switch.1",
                "Workspace(1)",
                "Workspace 1",
                Workspaces,
                alt(Key::Digit1),
            ),
            Workspace2 => m(
                "workspace.switch.2",
                "Workspace(2)",
                "Workspace 2",
                Workspaces,
                alt(Key::Digit2),
            ),
            Workspace3 => m(
                "workspace.switch.3",
                "Workspace(3)",
                "Workspace 3",
                Workspaces,
                alt(Key::Digit3),
            ),
            Workspace4 => m(
                "workspace.switch.4",
                "Workspace(4)",
                "Workspace 4",
                Workspaces,
                alt(Key::Digit4),
            ),
            Workspace5 => m(
                "workspace.switch.5",
                "Workspace(5)",
                "Workspace 5",
                Workspaces,
                alt(Key::Digit5),
            ),
            Workspace6 => m(
                "workspace.switch.6",
                "Workspace(6)",
                "Workspace 6",
                Workspaces,
                alt(Key::Digit6),
            ),
            Workspace7 => m(
                "workspace.switch.7",
                "Workspace(7)",
                "Workspace 7",
                Workspaces,
                alt(Key::Digit7),
            ),
            Workspace8 => m(
                "workspace.switch.8",
                "Workspace(8)",
                "Workspace 8",
                Workspaces,
                alt(Key::Digit8),
            ),
            Workspace9 => m(
                "workspace.switch.9",
                "Workspace(9)",
                "Workspace 9",
                Workspaces,
                alt(Key::Digit9),
            ),
            NextLayout => m(
                "layout.next",
                "NextLayout",
                "Next layout",
                Workspaces,
                alt(Key::PageDown),
            ),
            PrevLayout => m(
                "layout.previous",
                "PrevLayout",
                "Previous layout",
                Workspaces,
                alt(Key::PageUp),
            ),
            ChartLeft => m(
                "chart.focus.left",
                "ChartLeft",
                "Chart to the left",
                Charts,
                alt(Key::ArrowLeft),
            ),
            ChartRight => m(
                "chart.focus.right",
                "ChartRight",
                "Chart to the right",
                Charts,
                alt(Key::ArrowRight),
            ),
            ChartUp => m(
                "chart.focus.up",
                "ChartUp",
                "Chart above",
                Charts,
                alt(Key::ArrowUp),
            ),
            ChartDown => m(
                "chart.focus.down",
                "ChartDown",
                "Chart below",
                Charts,
                alt(Key::ArrowDown),
            ),
            MaximizeChart => m(
                "chart.maximize.toggle",
                "MaximizeChart",
                "Maximize chart or show all",
                Charts,
                alt(Key::Enter),
            ),
            Tool(_) => None,
        }
    }

    /// Returns the stable string ID of `self`, used as the key of saved
    /// overrides. It is also the Terminal command ID where the Terminal had
    /// that command first; the Terminal maps the other IDs to its own
    /// commands.
    pub const fn id(self) -> &'static str {
        match (self, self.meta()) {
            (ActionId::Tool(tool), _) => tool.meta().id,
            (_, Some(meta)) => meta.id,
            (_, None) => "",
        }
    }

    /// Returns the key the OpenTern reference stores `self` under (for
    /// example `Overview` or `tool:TrendLine`), for importing its settings.
    pub const fn upstream_id(self) -> &'static str {
        match (self, self.meta()) {
            (ActionId::Tool(tool), _) => tool.meta().upstream_id,
            (_, Some(meta)) => meta.upstream_id,
            (_, None) => "",
        }
    }

    /// Returns the English display title of `self`.
    pub const fn title(self) -> &'static str {
        match (self, self.meta()) {
            (ActionId::Tool(tool), _) => tool.meta().title,
            (_, Some(meta)) => meta.title,
            (_, None) => "",
        }
    }

    /// Returns the settings sheet category of `self`.
    pub const fn category(self) -> Category {
        match self.meta() {
            Some(meta) => meta.category,
            None => Category::DrawingTools,
        }
    }

    /// Returns the default chord of `self`, or `None` when it starts
    /// unbound.
    pub const fn default_chord(self) -> Option<Chord> {
        match (self, self.meta()) {
            (ActionId::Tool(tool), _) => tool.meta().default,
            (_, Some(meta)) => meta.default,
            (_, None) => None,
        }
    }

    /// Returns the chord the Web build binds to `self` by default instead of
    /// a default chord that browsers keep for their own tabs and windows
    /// (see [`Chord::is_browser_reserved`]), or `None` when the default
    /// reaches the page. The desktop app keeps the default.
    pub const fn web_alternative(self) -> Option<Chord> {
        use ActionId::*;
        /// Holds the primary modifier, Alt and Shift together.
        const PRIMARY_ALT_SHIFT: Modifiers = Modifiers {
            primary: true,
            alt: true,
            shift: true,
        };
        match self {
            NextWorkspace => Some(Chord::new(Modifiers::ALT_SHIFT, Key::PageDown)),
            PrevWorkspace => Some(Chord::new(Modifiers::ALT_SHIFT, Key::PageUp)),
            NewWorkspace => Some(Chord::new(Modifiers::PRIMARY_ALT, Key::N)),
            CloseWorkspace => Some(Chord::new(Modifiers::PRIMARY_ALT, Key::X)),
            ReopenWorkspace => Some(Chord::new(PRIMARY_ALT_SHIFT, Key::T)),
            _ => None,
        }
    }

    /// Returns the action whose stable ID is `id`, or `None` for an ID this
    /// version does not know.
    pub fn from_id(id: &str) -> Option<ActionId> {
        ActionId::ALL.into_iter().find(|action| action.id() == id)
    }

    /// Returns the action the OpenTern reference stores under `id`, or
    /// `None` when it names no configurable action.
    pub fn from_upstream_id(id: &str) -> Option<ActionId> {
        ActionId::ALL
            .into_iter()
            .find(|action| action.upstream_id() == id)
    }

    /// Returns the action that switches to workspace `number` (1 to 9).
    pub const fn workspace(number: u8) -> Option<ActionId> {
        use ActionId::*;
        match number {
            1 => Some(Workspace1),
            2 => Some(Workspace2),
            3 => Some(Workspace3),
            4 => Some(Workspace4),
            5 => Some(Workspace5),
            6 => Some(Workspace6),
            7 => Some(Workspace7),
            8 => Some(Workspace8),
            9 => Some(Workspace9),
            _ => None,
        }
    }

    /// Returns the workspace number (1 to 9) that `self` switches to, if it
    /// is a workspace switch.
    pub const fn workspace_number(self) -> Option<u8> {
        use ActionId::*;
        match self {
            Workspace1 => Some(1),
            Workspace2 => Some(2),
            Workspace3 => Some(3),
            Workspace4 => Some(4),
            Workspace5 => Some(5),
            Workspace6 => Some(6),
            Workspace7 => Some(7),
            Workspace8 => Some(8),
            Workspace9 => Some(9),
            _ => None,
        }
    }
}

impl std::fmt::Display for ActionId {
    /// Writes the stable string ID of the action.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.id())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{BTreeSet, HashMap};

    /// Pairs every OpenTern settings key (v0.3.16) with its default chord
    /// string (empty for unbound), in the reference's `Action::all()` order.
    const UPSTREAM: [(&str, &str); 76] = [
        ("Alert", "Alt A"),
        ("ResetView", "Alt R"),
        ("Snapshot", "Alt S"),
        ("Watch", "Alt W"),
        ("Overview", "Alt M"),
        ("FullScreen", "Shift F"),
        ("Undo", "Ctrl Z"),
        ("Redo", "Ctrl Y"),
        ("HideDrawings", "Ctrl Alt H"),
        ("LogScale", "Alt L"),
        ("PercentScale", "Alt P"),
        ("AutoScale", "Alt U"),
        ("NextWorkspace", "Ctrl Tab"),
        ("PrevWorkspace", "Ctrl Shift Tab"),
        ("NewWorkspace", "Ctrl T"),
        ("CloseWorkspace", "Ctrl W"),
        ("ReopenWorkspace", "Ctrl Shift T"),
        ("Workspace(1)", "Alt 1"),
        ("Workspace(2)", "Alt 2"),
        ("Workspace(3)", "Alt 3"),
        ("Workspace(4)", "Alt 4"),
        ("Workspace(5)", "Alt 5"),
        ("Workspace(6)", "Alt 6"),
        ("Workspace(7)", "Alt 7"),
        ("Workspace(8)", "Alt 8"),
        ("Workspace(9)", "Alt 9"),
        ("NextLayout", "Alt PageDown"),
        ("PrevLayout", "Alt PageUp"),
        ("ChartLeft", "Alt ArrowLeft"),
        ("ChartRight", "Alt ArrowRight"),
        ("ChartUp", "Alt ArrowUp"),
        ("ChartDown", "Alt ArrowDown"),
        ("MaximizeChart", "Alt Enter"),
        ("tool:Eraser", "Alt Shift E"),
        ("tool:TrendLine", "Alt T"),
        ("tool:Ray", "Alt Shift Y"),
        ("tool:ExtendedLine", "Alt Shift X"),
        ("tool:Arrow", "Alt Shift W"),
        ("tool:HorizontalLine", "Alt H"),
        ("tool:HorizontalRay", "Alt Shift H"),
        ("tool:VerticalLine", "Alt V"),
        ("tool:CrossLine", "Alt C"),
        ("tool:ParallelChannel", "Alt Shift C"),
        ("tool:RegressionTrend", ""),
        ("tool:FlatTopBottom", ""),
        ("tool:FibRetracement", "Alt F"),
        ("tool:FibExtension", "Alt Shift F"),
        ("tool:FibTimeZone", ""),
        ("tool:Pitchfork", "Alt Shift K"),
        ("tool:Path", "Alt Shift P"),
        ("tool:Triangle", "Alt Shift I"),
        ("tool:Abcd", ""),
        ("tool:Xabcd", ""),
        ("tool:HeadShoulders", ""),
        ("tool:ElliottImpulse", ""),
        ("tool:ElliottCorrection", ""),
        ("tool:ElliottTriangle", ""),
        ("tool:LongPosition", "Alt Shift L"),
        ("tool:ShortPosition", "Alt Shift S"),
        ("tool:AnchoredVwap", "Alt Shift V"),
        ("tool:FixedRangeVolumeProfile", "Alt Shift G"),
        ("tool:AnchoredVolumeProfile", "Alt Shift A"),
        ("tool:PriceRange", "Alt Shift Q"),
        ("tool:DateRange", "Alt Shift D"),
        ("tool:DatePriceRange", "Alt Shift J"),
        ("tool:Rectangle", "Alt Shift R"),
        ("tool:Ellipse", "Alt Shift O"),
        ("tool:Brush", "Alt Shift B"),
        ("tool:Highlighter", ""),
        ("tool:Text", "Alt Shift T"),
        ("tool:Callout", ""),
        ("tool:PriceLabel", ""),
        ("tool:ArrowUp", "Alt Shift U"),
        ("tool:ArrowDown", "Alt Shift N"),
        ("tool:Measure", "Alt Shift M"),
        ("tool:Zoom", "Alt Shift Z"),
    ];

    /// Checks the exact 76-action set, its order and every default chord
    /// against the reference table.
    #[test]
    fn registry_matches_upstream() {
        assert_eq!(ActionId::ALL.len(), 76);
        for (action, (upstream_id, chord)) in ActionId::ALL.into_iter().zip(UPSTREAM) {
            assert_eq!(action.upstream_id(), upstream_id, "{action:?}");
            assert_eq!(ActionId::from_upstream_id(upstream_id), Some(action));
            let expected = if chord.is_empty() {
                None
            } else {
                Some(Chord::parse(chord).unwrap_or_else(|e| panic!("{chord}: {e}")))
            };
            assert_eq!(action.default_chord(), expected, "{upstream_id}");
            let written = action.default_chord().map(|c| c.to_string());
            assert_eq!(written.as_deref().unwrap_or(""), chord, "{upstream_id}");
        }
    }

    /// Checks the split into 33 view and workspace actions and 43 tools, 31
    /// of them bound by default and 12 unbound.
    #[test]
    fn counts() {
        let tools: Vec<_> = ActionId::ALL
            .into_iter()
            .filter(|a| matches!(a, ActionId::Tool(_)))
            .collect();
        assert_eq!(tools.len(), 43);
        assert_eq!(ActionId::ALL.len() - tools.len(), 33);
        let bound = tools.iter().filter(|a| a.default_chord().is_some()).count();
        assert_eq!(bound, 31);
        assert_eq!(tools.len() - bound, 12);
        let all_tools: Vec<_> = DrawingTool::ALL.into_iter().map(ActionId::Tool).collect();
        assert_eq!(tools, all_tools, "tools follow toolbar order");
        assert!(
            ActionId::ALL
                .into_iter()
                .filter(|a| !matches!(a, ActionId::Tool(_)))
                .all(|a| a.default_chord().is_some()),
            "every view and workspace action has a default"
        );
    }

    /// Checks that stable IDs, upstream IDs and titles are unique and that
    /// IDs read back.
    #[test]
    fn ids_are_unique_and_round_trip() {
        let ids: BTreeSet<_> = ActionId::ALL.iter().map(|a| a.id()).collect();
        let upstream: BTreeSet<_> = ActionId::ALL.iter().map(|a| a.upstream_id()).collect();
        let titles: BTreeSet<_> = ActionId::ALL.iter().map(|a| a.title()).collect();
        assert_eq!(ids.len(), 76);
        assert_eq!(upstream.len(), 76);
        assert_eq!(titles.len(), 76);
        for action in ActionId::ALL {
            assert!(!action.id().is_empty() && !action.title().is_empty());
            assert!(
                action
                    .id()
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"-.".contains(&b)),
                "{action:?}: IDs are lowercase dotted words"
            );
            assert_eq!(ActionId::from_id(action.id()), Some(action));
            assert_eq!(action.to_string(), action.id());
        }
        assert_eq!(ActionId::from_id("no.such.action"), None);
        assert_eq!(
            ActionId::from_id("Alert"),
            None,
            "upstream keys are not IDs"
        );
    }

    /// Checks that no two default chords are the same.
    #[test]
    fn defaults_are_pairwise_distinct() {
        let mut seen: HashMap<Chord, ActionId> = HashMap::new();
        for action in ActionId::ALL {
            if let Some(chord) = action.default_chord()
                && let Some(other) = seen.insert(chord, action)
            {
                panic!("{action:?} and {other:?} share {chord}");
            }
        }
        assert_eq!(seen.len(), 64);
    }

    /// Checks that every default parses back from its written form and is
    /// assignable, except full screen's Shift+F.
    #[test]
    fn defaults_round_trip_and_are_assignable() {
        for action in ActionId::ALL {
            let Some(chord) = action.default_chord() else {
                continue;
            };
            assert_eq!(Chord::parse(&chord.to_string()), Ok(chord), "{action:?}");
            assert_eq!(Chord::parse(&chord.to_combo()), Ok(chord), "{action:?}");
            assert!(
                chord.is_assignable() || action == ActionId::FullScreen,
                "{action:?}: {chord}"
            );
        }
    }

    /// Checks that the IDs shared with the TypeScript Terminal's default
    /// hotkeys keep their chord there.
    #[test]
    fn terminal_command_ids_agree() {
        for (combo, id) in [
            ("mod+z", "drawing.undo"),
            ("mod+y", "drawing.redo"),
            ("alt+t", "drawing.tool.trendline"),
            ("alt+h", "drawing.tool.horizontal-line"),
            ("alt+f", "drawing.tool.fib-retracement"),
            ("alt+m", "market.overview.toggle"),
            ("shift+alt+q", "drawing.tool.price-range"),
        ] {
            let action = ActionId::from_id(id).unwrap_or_else(|| panic!("{id}"));
            assert_eq!(
                action.default_chord().map(Chord::to_combo).as_deref(),
                Some(combo)
            );
        }
    }

    /// Checks that exactly the browser-reserved defaults have a Web
    /// alternative, and that each alternative reaches the page, may be
    /// assigned and takes no other action's default or another alternative.
    #[test]
    fn web_alternatives() {
        let defaults: BTreeSet<Chord> = ActionId::ALL
            .into_iter()
            .filter_map(ActionId::default_chord)
            .collect();
        let mut seen = BTreeSet::new();
        for action in ActionId::ALL {
            let reserved = action
                .default_chord()
                .is_some_and(Chord::is_browser_reserved);
            let Some(alternative) = action.web_alternative() else {
                assert!(!reserved, "{action:?} needs a Web alternative");
                continue;
            };
            assert!(reserved, "{action:?} has a default the page receives");
            assert!(!alternative.is_browser_reserved(), "{action:?}");
            assert!(alternative.is_assignable(), "{action:?}");
            assert!(!defaults.contains(&alternative), "{action:?}");
            assert!(seen.insert(alternative), "{action:?}");
        }
        assert_eq!(seen.len(), 5);
    }

    /// Checks categories and workspace numbering.
    #[test]
    fn categories_and_workspaces() {
        let count = |c: Category| ActionId::ALL.iter().filter(|a| a.category() == c).count();
        assert_eq!(count(Category::General), 9);
        assert_eq!(count(Category::PriceScale), 3);
        assert_eq!(count(Category::Workspaces), 16);
        assert_eq!(count(Category::Charts), 5);
        assert_eq!(count(Category::DrawingTools), 43);
        for n in 1..=9 {
            let action = ActionId::workspace(n).unwrap_or_else(|| panic!("{n}"));
            assert_eq!(action.workspace_number(), Some(n));
        }
        assert_eq!(ActionId::workspace(0), None);
        assert_eq!(ActionId::workspace(10), None);
        assert_eq!(ActionId::Undo.workspace_number(), None);
        let category_ids: BTreeSet<_> = Category::ALL.iter().map(|c| c.id()).collect();
        assert_eq!(category_ids.len(), Category::ALL.len());
    }

    /// Checks that Alt with a digit switches workspaces, as in OpenTern and
    /// TradingView, and that no default takes Alt Shift 1, 2, 4 or 8: the
    /// Web Terminal's fixed grid layout keys (`TERMINAL_HOTKEYS` in
    /// `joseph-terminal/packages/terminal-shell/src/keymap.ts`).
    #[test]
    fn alt_digits_are_workspaces_and_alt_shift_digits_stay_free() {
        let digits = [
            Key::Digit1,
            Key::Digit2,
            Key::Digit3,
            Key::Digit4,
            Key::Digit5,
            Key::Digit6,
            Key::Digit7,
            Key::Digit8,
            Key::Digit9,
        ];
        for (number, key) in (1..=9).zip(digits) {
            let owner = ActionId::ALL
                .iter()
                .find(|action| action.default_chord() == alt(key))
                .copied();
            assert_eq!(owner, ActionId::workspace(number), "Alt {number}");
        }
        for key in [Key::Digit1, Key::Digit2, Key::Digit4, Key::Digit8] {
            assert!(
                ActionId::ALL
                    .iter()
                    .all(|action| action.default_chord() != alt_shift(key)),
                "Alt Shift {key:?}"
            );
        }
    }
}
