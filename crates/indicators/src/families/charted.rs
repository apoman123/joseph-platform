// SPDX-License-Identifier: AGPL-3.0-only
//! Profiles and seasonality: Volume Profile Visible Range, Session Volume
//! Profile, Visible Average Price and Seasonality.
//!
//! These studies plot no series. Each draws objects from the bars it has
//! been fed: volume profiles as [`Drawing::Profile`], the visible average as
//! a line and label, and seasonality as a [`Drawing::Table`].
//!
//! The visible-range studies (`vpvr` and `vap`) compute over every bar they
//! have been fed. The caller feeds exactly the visible bars and builds a new
//! instance when the visible range changes.
//!
//! Without lower-timeframe data, a volume profile spreads each bar's volume
//! evenly over the price range between its low and high, so rows can differ
//! slightly from a profile built from intrabar trades.
//!
//! Specification: OpenTern v0.3.15 crates/series/src/builtins/charted.rs (MIT).
//! Implementation written from the published definitions.

use crate::bar::Bar;
use crate::params::Value;
use crate::spec::{
    Category, Format, InputKind, InputSpec, LineStyle, Placement, Rgba, Spec, choice, flag, float,
    int,
};
use crate::study::{Builtin, Context, Drawing, ProfileRow, Step, Study};
use crate::{Params, clone_checkpoint};
use jiff::Timestamp;
use jiff::civil::Date;
use jiff::tz::TimeZone;
use std::sync::Arc;

/// Up-bar volume outside the value area.
const VP_UP: Rgba = Rgba(0x2962_ff4d);
/// Down-bar volume outside the value area.
const VP_DOWN: Rgba = Rgba(0xfbc0_2d4d);
/// Up-bar volume inside the value area.
const VP_VA_UP: Rgba = Rgba(0x2962_ffb3);
/// Down-bar volume inside the value area.
const VP_VA_DOWN: Rgba = Rgba(0xfbc0_2db3);
/// Point of control line.
const VP_POC: Rgba = Rgba(0xff00_00ff);
/// Visible Average Price line.
const VAP_COLOR: Rgba = Rgba::rgb(0xff, 0x98, 0x00);
/// One day in milliseconds; bars at least this wide are dated in UTC.
const DAY_MS: i64 = 86_400_000;
/// Month column headings of the seasonality table.
const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// Returns a color input `id` labelled `title` defaulting to `color`.
fn colour(id: &'static str, title: &'static str, color: Rgba) -> InputSpec {
    InputSpec {
        id,
        title,
        kind: InputKind::Color,
        default: Value::Color(color.0),
        group: None,
    }
}

/// Returns a declaration with no plots, levels or fills; pane studies show
/// two decimals and overlays the price precision.
fn charted(
    id: &'static str,
    name: &'static str,
    short_name: &'static str,
    category: Category,
    placement: Placement,
    inputs: Vec<InputSpec>,
) -> Spec {
    Spec {
        id,
        name,
        short_name,
        category,
        placement,
        format: match placement {
            Placement::Pane => Format::Fixed { precision: 2 },
            Placement::Overlay => Format::Price,
        },
        inputs,
        plots: Vec::new(),
        levels: Vec::new(),
        fills: Vec::new(),
    }
}

/// Returns the volume-profile inputs with the profile `width` default, in percent.
///
/// `volume`, `width`, `placement`, `poc`, `va_lines` and the colors only
/// change how a renderer draws the profile; `rows` and `va` change its numbers.
fn profile_inputs(width: f64) -> Vec<InputSpec> {
    vec![
        int("rows", "Number of rows", 24, 1, 1000),
        float("va", "Value area volume %", 70.0, 0.0, 100.0, 1.0),
        choice("volume", "Volume", "Up/Down", &["Up/Down", "Total"]),
        float("width", "Width %", width, 1.0, 100.0, 1.0),
        choice("placement", "Placement", "Right", &["Right", "Left"]),
        flag("poc", "Show POC", true),
        flag("va_lines", "Show value area high and low", false),
        colour("up", "Up volume", VP_UP).in_group("Style"),
        colour("down", "Down volume", VP_DOWN).in_group("Style"),
        colour("va_up", "Value area up", VP_VA_UP).in_group("Style"),
        colour("va_down", "Value area down", VP_VA_DOWN).in_group("Style"),
        colour("poc_color", "POC", VP_POC).in_group("Style"),
    ]
}

/// Returns the civil date of `time_ms` in `time_zone`, or `None` when the
/// time is outside the supported calendar range.
fn civil_date(time_ms: i64, time_zone: &TimeZone) -> Option<Date> {
    let timestamp = Timestamp::from_millisecond(time_ms).ok()?;
    Some(time_zone.to_datetime(timestamp).date())
}

/// One bar's contribution to a volume profile.
#[derive(Clone, Copy, Debug)]
struct Slice {
    /// Lowest price of the bar.
    low: f64,
    /// Highest price of the bar.
    high: f64,
    /// Traded volume, possibly missing.
    volume: f64,
    /// Whether the bar closed at or above its open.
    rising: bool,
}

impl Slice {
    /// Returns the profile contribution of `bar`.
    fn of(bar: &Bar) -> Self {
        Self {
            low: bar.low,
            high: bar.high,
            volume: bar.volume,
            rising: bar.close >= bar.open,
        }
    }
}

/// Settings that shape a profile's numbers.
#[derive(Clone, Copy, Debug)]
struct ProfileShape {
    /// Number of price rows.
    rows: usize,
    /// Share of the total volume the value area holds, in `[0, 1]`.
    value_area: f64,
}

impl ProfileShape {
    /// Returns the shape set by the `rows` and `va` inputs of `params`.
    fn from_params(params: &Params) -> Self {
        Self {
            rows: params.len("rows").min(1000),
            value_area: (params.float("va") / 100.0).clamp(0.0, 1.0),
        }
    }

    /// Returns the volume profile of `slices` spanning `from_ms` to `to_ms`,
    /// or `None` when no slice has a finite price or none traded volume.
    ///
    /// Rows split the range from the lowest low to the highest high evenly;
    /// a row includes its lower bound and the top row also its upper bound.
    /// A bar's volume goes to rows in proportion to the part of its range
    /// they cover, or wholly to one row when its range has no height or fits
    /// in one row. The point of control is the row with the most volume,
    /// the higher row on ties. The value area grows from it one row at a
    /// time toward the neighbor with more volume (the higher one on ties)
    /// until it holds the requested share. The common method compares pairs
    /// of rows instead; this follows the single-row expansion of the
    /// specification source.
    fn build(&self, slices: &[Slice], from_ms: i64, to_ms: i64) -> Option<Drawing> {
        let rows = self.rows.max(1);
        let finite = || {
            slices
                .iter()
                .filter(|s| s.low.is_finite() && s.high.is_finite())
        };
        let low = finite().map(|s| s.low).fold(f64::INFINITY, f64::min);
        let high = finite().map(|s| s.high).fold(f64::NEG_INFINITY, f64::max);
        if !low.is_finite() || !high.is_finite() {
            return None;
        }
        // A range without height gets a sliver so every row has a size.
        let span = if high > low {
            high - low
        } else {
            low.abs().max(1.0) * 1e-6
        };
        let step = span / rows as f64;
        let row_of = |price: f64| {
            let index = ((price - low) / step).floor();
            if index <= 0.0 {
                0
            } else {
                (index as usize).min(rows - 1)
            }
        };
        let mut up = vec![0.0; rows];
        let mut down = vec![0.0; rows];
        for slice in finite() {
            if !slice.volume.is_finite() || slice.volume <= 0.0 {
                continue;
            }
            let side = if slice.rising { &mut up } else { &mut down };
            let (first, last) = (row_of(slice.low), row_of(slice.high));
            let range = slice.high - slice.low;
            if range <= 0.0 || first == last {
                side[first] += slice.volume;
                continue;
            }
            for (row, volume) in side.iter_mut().enumerate().take(last + 1).skip(first) {
                let bottom = low + row as f64 * step;
                let top = bottom + step;
                let overlap = (top.min(slice.high) - bottom.max(slice.low)).max(0.0);
                *volume += slice.volume * overlap / range;
            }
        }
        let total = |row: usize| up[row] + down[row];
        let sum: f64 = (0..rows).map(total).sum();
        if sum <= 0.0 {
            return None;
        }
        let mut poc = 0;
        for row in 1..rows {
            if total(row) >= total(poc) {
                poc = row;
            }
        }
        let target = sum * self.value_area;
        let (mut lower, mut upper) = (poc, poc);
        let mut held = total(poc);
        while held < target && (lower > 0 || upper + 1 < rows) {
            let below = if lower > 0 { total(lower - 1) } else { -1.0 };
            let above = if upper + 1 < rows {
                total(upper + 1)
            } else {
                -1.0
            };
            if above >= below {
                upper += 1;
                held += above;
            } else {
                lower -= 1;
                held += below;
            }
        }
        Some(Drawing::Profile {
            from_ms,
            to_ms,
            rows: (0..rows)
                .map(|row| ProfileRow {
                    low: low + row as f64 * step,
                    high: low + (row + 1) as f64 * step,
                    up_volume: up[row],
                    down_volume: down[row],
                })
                .collect(),
            poc,
            value_area: (lower, upper),
        })
    }
}

/// Volume Profile Visible Range: one profile over every bar fed.
#[derive(Clone)]
struct VisibleRangeProfile {
    /// Rows and value-area share.
    shape: ProfileShape,
    /// Nominal bar width, added to the last bar's start for the right edge.
    interval_ms: i64,
    /// Start of the first bar fed, if any.
    first_ms: Option<i64>,
    /// Start of the latest bar fed.
    last_ms: i64,
    /// Contribution of every bar fed.
    slices: Vec<Slice>,
}

impl Study for VisibleRangeProfile {
    /// Adds `bar` to the profile; there are no plots.
    fn update(&mut self, bar: &Bar) -> Step {
        self.first_ms.get_or_insert(bar.time_ms);
        self.last_ms = bar.time_ms;
        self.slices.push(Slice::of(bar));
        Step::default()
    }

    clone_checkpoint!();

    /// Returns the profile of every bar fed, from the first bar's start to
    /// the latest bar's end.
    fn drawings(&self) -> Vec<Drawing> {
        self.first_ms
            .and_then(|from_ms| {
                self.shape
                    .build(&self.slices, from_ms, self.last_ms + self.interval_ms)
            })
            .into_iter()
            .collect()
    }
}

/// Creates Volume Profile Visible Range from `params` and `context`.
fn create_vpvr(params: &Params, context: &Context) -> Box<dyn Study> {
    Box::new(VisibleRangeProfile {
        shape: ProfileShape::from_params(params),
        interval_ms: context.interval_ms,
        first_ms: None,
        last_ms: 0,
        slices: Vec::new(),
    })
}

/// Bars of the session being built.
#[derive(Clone)]
struct OpenSession {
    /// Calendar day of the session in the exchange time zone.
    date: Date,
    /// Start of the session's first bar.
    from_ms: i64,
    /// Start of the session's latest bar.
    last_ms: i64,
    /// Contribution of each bar in the session.
    slices: Vec<Slice>,
}

/// Session Volume Profile: one profile per exchange-time-zone day.
#[derive(Clone)]
struct SessionProfile {
    /// Rows and value-area share.
    shape: ProfileShape,
    /// Nominal bar width, added to a session's last bar start for its right edge.
    interval_ms: i64,
    /// Exchange time zone whose day boundaries start sessions.
    time_zone: TimeZone,
    /// Profiles of finished sessions, shared so checkpoints stay cheap.
    finished: Arc<Vec<Drawing>>,
    /// The session still receiving bars, if any.
    open: Option<OpenSession>,
}

impl SessionProfile {
    /// Returns the profile of `session`, if it traded.
    fn close(&self, session: &OpenSession) -> Option<Drawing> {
        self.shape.build(
            &session.slices,
            session.from_ms,
            session.last_ms + self.interval_ms,
        )
    }
}

impl Study for SessionProfile {
    /// Adds `bar` to its day's session, finishing the previous session when
    /// `bar` starts a new day; bars outside the calendar range are ignored.
    fn update(&mut self, bar: &Bar) -> Step {
        let Some(date) = civil_date(bar.time_ms, &self.time_zone) else {
            return Step::default();
        };
        let finished = self
            .open
            .take_if(|open| open.date != date)
            .and_then(|open| self.close(&open));
        if let Some(profile) = finished {
            Arc::make_mut(&mut self.finished).push(profile);
        }
        let session = self.open.get_or_insert_with(|| OpenSession {
            date,
            from_ms: bar.time_ms,
            last_ms: bar.time_ms,
            slices: Vec::new(),
        });
        session.last_ms = bar.time_ms;
        session.slices.push(Slice::of(bar));
        Step::default()
    }

    clone_checkpoint!();

    /// Returns the profile of each session that traded, oldest first, the
    /// open session last.
    fn drawings(&self) -> Vec<Drawing> {
        let mut drawings = self.finished.as_ref().clone();
        drawings.extend(self.open.as_ref().and_then(|open| self.close(open)));
        drawings
    }
}

/// Creates the Session Volume Profile from `params` and `context`.
fn create_vpsv(params: &Params, context: &Context) -> Box<dyn Study> {
    Box::new(SessionProfile {
        shape: ProfileShape::from_params(params),
        interval_ms: context.interval_ms,
        time_zone: context.time_zone.clone(),
        finished: Arc::new(Vec::new()),
        open: None,
    })
}

/// Visible Average Price: the mean close of every bar fed.
#[derive(Clone)]
struct VisibleAverage {
    /// Nominal bar width, added to the last bar's start for the right edge.
    interval_ms: i64,
    /// Start of the first bar fed, if any.
    first_ms: Option<i64>,
    /// Start of the latest bar fed.
    last_ms: i64,
    /// Sum of finite closes.
    sum: f64,
    /// Number of finite closes.
    count: usize,
    /// Line and label color.
    color: Rgba,
}

impl Study for VisibleAverage {
    /// Adds the close of `bar` to the mean, ignoring a missing close.
    fn update(&mut self, bar: &Bar) -> Step {
        self.first_ms.get_or_insert(bar.time_ms);
        self.last_ms = bar.time_ms;
        if bar.close.is_finite() {
            self.sum += bar.close;
            self.count += 1;
        }
        Step::default()
    }

    clone_checkpoint!();

    /// Returns a horizontal line at the mean close across the bars fed and a
    /// `VAP` label at its right end; nothing before a finite close.
    ///
    /// The line uses the `color` input's default: the inputs API has no
    /// color accessor yet, so renderers apply the `color` and `width` inputs.
    /// The label carries the price as its anchor for the renderer to format
    /// at the instrument's precision.
    fn drawings(&self) -> Vec<Drawing> {
        let Some(from_ms) = self.first_ms.filter(|_| self.count > 0) else {
            return Vec::new();
        };
        let average = self.sum / self.count as f64;
        let to_ms = self.last_ms + self.interval_ms;
        vec![
            Drawing::Line {
                from_ms,
                from_price: average,
                to_ms,
                to_price: average,
                extend_right: false,
                color: self.color,
                style: LineStyle::Solid,
            },
            Drawing::Label {
                time_ms: to_ms,
                price: average,
                text: "VAP".into(),
                color: self.color,
            },
        ]
    }
}

/// Creates the Visible Average Price from `params`, which style the drawing,
/// and the bar width in `context`.
fn create_vap(params: &Params, context: &Context) -> Box<dyn Study> {
    Box::new(VisibleAverage {
        color: params.color("color"),
        interval_ms: context.interval_ms,
        first_ms: None,
        last_ms: 0,
        sum: 0.0,
        count: 0,
    })
}

/// First open and last close of one calendar month.
#[derive(Clone, Copy, Debug)]
struct MonthBar {
    /// Calendar year.
    year: i16,
    /// Calendar month, 1 to 12.
    month: i8,
    /// Open of the month's first bar.
    open: f64,
    /// Close of the month's latest bar.
    close: f64,
}

/// One year of monthly returns in percent.
#[derive(Clone, Debug)]
struct YearReturns {
    /// Calendar year.
    year: i16,
    /// Return of each month against the previous month's close, or missing.
    months: [f64; 12],
    /// Return of the year's latest close against the previous year's close.
    whole_year: f64,
}

/// Seasonality: monthly returns by year with per-month averages and counts.
#[derive(Clone)]
struct Seasonality {
    /// Time zone whose calendar months group the bars.
    time_zone: TimeZone,
    /// Number of most recent calendar years shown, the current one included.
    years: usize,
    /// Every calendar month fed, oldest first.
    months: Vec<MonthBar>,
}

impl Seasonality {
    /// Returns every year's monthly returns, newest year first.
    ///
    /// A month's return is its last close against the previous month's last
    /// close; the very first month, which has none, is measured from its
    /// first open. A year's return is its latest close against the close
    /// before the year began, or the year's first open when there is none.
    /// A zero base leaves the return missing.
    fn returns(&self) -> Vec<YearReturns> {
        let percent = |close: f64, base: f64| {
            if base == 0.0 {
                f64::NAN
            } else {
                (close / base - 1.0) * 100.0
            }
        };
        let mut years: Vec<YearReturns> = Vec::new();
        let mut previous: Option<f64> = None;
        let mut year_base = f64::NAN;
        for month in &self.months {
            if years.last().is_none_or(|row| row.year != month.year) {
                year_base = previous.unwrap_or(month.open);
                years.push(YearReturns {
                    year: month.year,
                    months: [f64::NAN; 12],
                    whole_year: f64::NAN,
                });
            }
            let base = previous.unwrap_or(month.open);
            if let Some(row) = years.last_mut() {
                let column = usize::try_from(month.month - 1).unwrap_or(0).min(11);
                row.months[column] = percent(month.close, base);
                row.whole_year = percent(month.close, year_base);
            }
            previous = Some(month.close);
        }
        years.reverse();
        years
    }
}

/// Returns `value` as a percentage with two decimals, `0.00%` for slivers
/// that would print as `-0.00%`, or a dash when missing.
fn percent_text(value: f64) -> String {
    if !value.is_finite() {
        "—".into()
    } else if value.abs() < 0.005 {
        "0.00%".into()
    } else {
        format!("{value:.2}%")
    }
}

impl Study for Seasonality {
    /// Records `bar` in its calendar month; bars with a missing close or a
    /// time outside the calendar range are ignored.
    fn update(&mut self, bar: &Bar) -> Step {
        if !bar.close.is_finite() {
            return Step::default();
        }
        let Some(date) = civil_date(bar.time_ms, &self.time_zone) else {
            return Step::default();
        };
        match self.months.last_mut() {
            Some(last) if last.year == date.year() && last.month == date.month() => {
                last.close = bar.close;
            }
            _ => self.months.push(MonthBar {
                year: date.year(),
                month: date.month(),
                open: if bar.open.is_finite() {
                    bar.open
                } else {
                    bar.close
                },
                close: bar.close,
            }),
        }
        Step::default()
    }

    clone_checkpoint!();

    /// Returns the table of the latest `years` years, newest first, with a
    /// column per month and one for the whole year, followed by an
    /// `Average` row and an `Up / down` row counting rises and falls per
    /// column; nothing before the first bar.
    fn drawings(&self) -> Vec<Drawing> {
        let mut years = self.returns();
        if years.is_empty() {
            return Vec::new();
        }
        years.truncate(self.years);
        let column = |index: usize| -> Vec<f64> {
            years
                .iter()
                .map(|row| {
                    if index == 12 {
                        row.whole_year
                    } else {
                        row.months[index]
                    }
                })
                .filter(|value| value.is_finite())
                .collect()
        };
        let mut header = vec!["Date".to_string()];
        header.extend(MONTHS.iter().map(|month| month.to_string()));
        header.push("Year".into());
        let mut rows: Vec<Vec<String>> = years
            .iter()
            .map(|row| {
                let mut cells = vec![row.year.to_string()];
                cells.extend(row.months.iter().map(|value| percent_text(*value)));
                cells.push(percent_text(row.whole_year));
                cells
            })
            .collect();
        let mut averages = vec!["Average".to_string()];
        let mut counts = vec!["Up / down".to_string()];
        for index in 0..13 {
            let values = column(index);
            let average = if values.is_empty() {
                f64::NAN
            } else {
                values.iter().sum::<f64>() / values.len() as f64
            };
            averages.push(percent_text(average));
            let up = values.iter().filter(|value| **value > 0.0).count();
            let down = values.iter().filter(|value| **value < 0.0).count();
            counts.push(format!("{up}/{down}"));
        }
        rows.push(averages);
        rows.push(counts);
        vec![Drawing::Table { header, rows }]
    }
}

/// Creates Seasonality from `params` and `context`.
///
/// Bars a day or wider are dated at midnight UTC of their trading date, as
/// in the specification source, so their months are read in UTC; intraday
/// bars use the exchange time zone.
fn create_seasonality(params: &Params, context: &Context) -> Box<dyn Study> {
    Box::new(Seasonality {
        time_zone: if context.interval_ms >= DAY_MS {
            TimeZone::UTC
        } else {
            context.time_zone.clone()
        },
        years: params.len("years"),
        months: Vec::new(),
    })
}

/// Returns the built-ins of this family.
pub(crate) fn builtins() -> Vec<Builtin> {
    let mut session_inputs = profile_inputs(70.0);
    // Session profiles sit at the start of their session.
    session_inputs.retain(|input| input.id != "placement");
    vec![
        Builtin {
            spec: charted(
                "vpvr",
                "Volume Profile Visible Range",
                "VPVR",
                Category::Volume,
                Placement::Overlay,
                profile_inputs(30.0),
            ),
            create: create_vpvr,
        },
        Builtin {
            spec: charted(
                "vpsv",
                "Session Volume Profile",
                "SVP",
                Category::Volume,
                Placement::Overlay,
                session_inputs,
            ),
            create: create_vpsv,
        },
        Builtin {
            spec: charted(
                "vap",
                "Visible Average Price",
                "VAP",
                Category::Trend,
                Placement::Overlay,
                vec![
                    colour("color", "Line", VAP_COLOR),
                    int("width", "Line width", 1, 1, 4),
                ],
            ),
            create: create_vap,
        },
        Builtin {
            // The specification lists Seasonality under Trend; this crate
            // has a category for studies rendered as their own chart.
            spec: charted(
                "seasonality",
                "Seasonality",
                "Seasonality",
                Category::Chart,
                Placement::Pane,
                vec![int("years", "Number of years", 3, 1, 10)],
            ),
            create: create_seasonality,
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::builtins;
    use crate::bar::Bar;
    use crate::families::testing::{MINUTE_MS, assert_incremental_matches_batch};
    use crate::params::Value;
    use crate::study::{Context, Drawing, ProfileRow, Study, run_batch};
    use crate::ta::NA;
    use jiff::tz::{TimeZone, offset};

    /// Start of 2024-01-01 in UTC epoch milliseconds.
    const JAN_1_2024_MS: i64 = 1_704_067_200_000;
    /// One hour in milliseconds.
    const HOUR_MS: i64 = 3_600_000;
    /// One day in milliseconds.
    const DAY_MS: i64 = 86_400_000;

    /// Returns a bar at `time_ms` with `open`, `high`, `low`, `close` and `volume`.
    fn bar(time_ms: i64, open: f64, high: f64, low: f64, close: f64, volume: f64) -> Bar {
        Bar::new(time_ms, open, high, low, close, volume)
    }

    /// Returns the epoch milliseconds of midnight UTC on `year`-`month`-`day`.
    fn utc_day(year: i16, month: i8, day: i8) -> i64 {
        jiff::civil::date(year, month, day)
            .to_zoned(TimeZone::UTC)
            .expect("valid date")
            .timestamp()
            .as_millisecond()
    }

    /// Runs `id` over `bars` with `overrides` in `context` and returns its drawings.
    fn drawings(
        id: &str,
        overrides: &[(&str, Value)],
        context: &Context,
        bars: &[Bar],
    ) -> Vec<Drawing> {
        let builtin = crate::by_id(id).expect("registered built-in");
        run_batch(builtin, overrides, context, bars)
            .expect("valid test overrides")
            .drawings
    }

    /// Asserts that streaming `id` over `bars` in `context`, with a
    /// provisional checkpoint before each bar, ends with the batch drawings,
    /// and that every provisional drawing matches a batch run up to that bar.
    fn assert_drawings_incremental(
        id: &str,
        overrides: &[(&str, Value)],
        context: &Context,
        bars: &[Bar],
    ) {
        assert_incremental_matches_batch(id, overrides, bars);
        let builtin = crate::by_id(id).expect("registered built-in");
        let mut study: Box<dyn Study> = builtin
            .instantiate(overrides, context)
            .expect("valid test overrides");
        for (index, bar) in bars.iter().enumerate() {
            let mut provisional = study.checkpoint();
            let mut wobble = *bar;
            wobble.close += 0.5;
            provisional.update(&wobble);
            let mut expected = bars[..=index].to_vec();
            expected[index] = wobble;
            assert_eq!(
                provisional.drawings(),
                drawings(id, overrides, context, &expected)
            );
            study.update(bar);
        }
        assert_eq!(study.drawings(), drawings(id, overrides, context, bars));
    }

    /// Returns a one-minute context in `time_zone`.
    fn context_in(time_zone: TimeZone) -> Context {
        Context {
            interval_ms: MINUTE_MS,
            time_zone,
        }
    }

    /// Returns the profile fields of `drawing`.
    ///
    /// # Panics
    ///
    /// Panics if `drawing` is not a profile.
    fn profile(drawing: &Drawing) -> (i64, i64, &[ProfileRow], usize, (usize, usize)) {
        match drawing {
            Drawing::Profile {
                from_ms,
                to_ms,
                rows,
                poc,
                value_area,
            } => (*from_ms, *to_ms, rows, *poc, *value_area),
            other => panic!("expected a profile, got {other:?}"),
        }
    }

    /// Returns the header and rows of `drawing`.
    ///
    /// # Panics
    ///
    /// Panics if `drawing` is not a table.
    fn table(drawing: &Drawing) -> (&[String], &[Vec<String>]) {
        match drawing {
            Drawing::Table { header, rows } => (header, rows),
            other => panic!("expected a table, got {other:?}"),
        }
    }

    /// Checks that this module registers exactly the four charted studies.
    #[test]
    fn registers_exactly_the_charted_family() {
        let mut ids: Vec<_> = builtins().iter().map(|builtin| builtin.spec.id).collect();
        ids.sort_unstable();
        assert_eq!(ids, ["seasonality", "vap", "vpsv", "vpvr"]);
        let vpsv = crate::by_id("vpsv").unwrap();
        assert!(vpsv.spec.input("placement").is_none());
        assert_eq!(
            vpsv.spec.input("width").unwrap().default,
            Value::Float(70.0)
        );
        assert_eq!(
            crate::by_id("vpvr")
                .unwrap()
                .spec
                .input("width")
                .unwrap()
                .default,
            Value::Float(30.0)
        );
    }

    /// Checks rows, the point of control and the default 70% value area.
    #[test]
    fn vpvr_spreads_volume_and_grows_the_value_area() {
        // Up bar 10..20 with 100 spreads 10 per row over rows of height 1.
        // Down bar 12..15 with 30 adds 10 to rows 2, 3 and 4 (row 5 starts at
        // 15 and overlaps nothing). Totals: 10, 10, 20, 20, 20, 10, 10, 10, 10, 10.
        // POC: rows 2-4 tie at 20, the highest wins -> 4.
        // Value area to 0.7 * 130 = 91 from 20: row 3 (20 > 10) -> 40,
        // row 2 (20 > 10) -> 60, rows 1 and 5 tie at 10 so up: row 5 -> 70,
        // row 6 -> 80, row 7 -> 90, row 8 -> 100 -> rows 2..=8.
        let bars = [
            bar(0, 10.0, 20.0, 10.0, 15.0, 100.0),
            bar(MINUTE_MS, 15.0, 15.0, 12.0, 12.0, 30.0),
        ];
        let context = context_in(TimeZone::UTC);
        let drawn = drawings("vpvr", &[("rows", 10.into())], &context, &bars);
        assert_eq!(drawn.len(), 1);
        let (from_ms, to_ms, rows, poc, value_area) = profile(&drawn[0]);
        assert_eq!((from_ms, to_ms), (0, 2 * MINUTE_MS));
        assert_eq!(rows.len(), 10);
        assert_eq!(
            rows[0],
            ProfileRow {
                low: 10.0,
                high: 11.0,
                up_volume: 10.0,
                down_volume: 0.0
            }
        );
        let totals: Vec<f64> = rows.iter().map(|r| r.up_volume + r.down_volume).collect();
        for (total, expected) in totals
            .iter()
            .zip([10.0, 10.0, 20.0, 20.0, 20.0, 10.0, 10.0, 10.0, 10.0, 10.0])
        {
            assert!((total - expected).abs() < 1e-9, "{totals:?}");
        }
        assert!((rows[3].down_volume - 10.0).abs() < 1e-9);
        assert_eq!(rows[5].down_volume, 0.0);
        assert_eq!(poc, 4);
        assert_eq!(value_area, (2, 8));
        // A 100% value area spans every row; 0% is the POC alone.
        let all = drawings(
            "vpvr",
            &[("rows", 10.into()), ("va", 100.into())],
            &context,
            &bars,
        );
        assert_eq!(profile(&all[0]).4, (0, 9));
        let none = drawings(
            "vpvr",
            &[("rows", 10.into()), ("va", 0.into())],
            &context,
            &bars,
        );
        assert_eq!(profile(&none[0]).4, (4, 4));
        assert_drawings_incremental("vpvr", &[("rows", 10.into())], &context, &bars);
    }

    /// Checks bucket edges: lower bounds are inclusive and the top price
    /// lands in the top row.
    #[test]
    fn vpvr_assigns_boundary_prices_to_rows() {
        // Range 0..4 in four rows of height 1. A point bar at 1 goes to row 1,
        // a point bar at 4 to the top row 3, and a bar spanning 2..3 exactly
        // fits row 2 (its high is row 3's lower bound but covers none of it).
        let bars = [
            bar(0, 0.0, 0.0, 0.0, 0.0, 1.0),
            bar(MINUTE_MS, 1.0, 1.0, 1.0, 1.0, 2.0),
            bar(2 * MINUTE_MS, 4.0, 4.0, 4.0, 4.0, 4.0),
            bar(3 * MINUTE_MS, 3.0, 3.0, 2.0, 2.0, 8.0),
        ];
        let context = context_in(TimeZone::UTC);
        let drawn = drawings("vpvr", &[("rows", 4.into())], &context, &bars);
        let (_, _, rows, poc, _) = profile(&drawn[0]);
        let totals: Vec<f64> = rows.iter().map(|r| r.up_volume + r.down_volume).collect();
        assert_eq!(totals, [1.0, 2.0, 8.0, 4.0]);
        assert_eq!(rows[2].down_volume, 8.0);
        assert_eq!((rows[3].low, rows[3].high), (3.0, 4.0));
        assert_eq!(poc, 2);
        assert_drawings_incremental("vpvr", &[("rows", 4.into())], &context, &bars);
    }

    /// Checks warmup, a flat price range, zero and missing volume.
    #[test]
    fn vpvr_handles_flat_prices_and_missing_volume() {
        let context = context_in(TimeZone::UTC);
        assert!(drawings("vpvr", &[], &context, &[]).is_empty());
        // Every bar at 100: all volume lands in the bottom row.
        let flat = [
            bar(0, 100.0, 100.0, 100.0, 100.0, 5.0),
            bar(MINUTE_MS, 100.0, 100.0, 100.0, 100.0, 7.0),
        ];
        let drawn = drawings("vpvr", &[], &context, &flat);
        let (_, _, rows, poc, value_area) = profile(&drawn[0]);
        assert_eq!(rows.len(), 24);
        assert_eq!(rows[0].up_volume, 12.0);
        assert_eq!((poc, value_area), (0, (0, 0)));
        // No volume at all: nothing to draw.
        let silent = [
            bar(0, 1.0, 2.0, 0.0, 1.0, 0.0),
            bar(MINUTE_MS, 1.0, 2.0, 0.0, 1.0, NA),
        ];
        assert!(drawings("vpvr", &[], &context, &silent).is_empty());
        // A bar without volume still widens the price range.
        let mixed = [
            bar(0, 0.0, 4.0, 0.0, 4.0, NA),
            bar(MINUTE_MS, 3.0, 4.0, 3.0, 4.0, 6.0),
        ];
        let drawn = drawings("vpvr", &[("rows", 4.into())], &context, &mixed);
        let (_, _, rows, poc, _) = profile(&drawn[0]);
        assert_eq!(rows[0].low, 0.0);
        assert_eq!(poc, 3);
        assert_drawings_incremental("vpvr", &[("rows", 4.into())], &context, &mixed);
    }

    /// Checks that sessions split on exchange-time-zone day boundaries.
    #[test]
    fn vpsv_starts_a_profile_each_exchange_day() {
        // Hourly bars from 2024-01-01 14:00 UTC: at UTC+8 the 16:00 UTC bar
        // opens 2 January, so the first two bars form one session and the
        // last two another; in UTC all four share 1 January.
        let start = JAN_1_2024_MS + 14 * HOUR_MS;
        let bars: Vec<Bar> = [(10.0, 100.0), (11.0, 50.0), (12.0, 40.0), (13.0, 30.0)]
            .iter()
            .enumerate()
            .map(|(index, &(price, volume))| {
                bar(
                    start + index as i64 * HOUR_MS,
                    price,
                    price + 1.0,
                    price,
                    price + 1.0,
                    volume,
                )
            })
            .collect();
        let hourly = |time_zone| Context {
            interval_ms: HOUR_MS,
            time_zone,
        };
        let taipei = hourly(TimeZone::fixed(offset(8)));
        let split = drawings("vpsv", &[("rows", 2.into())], &taipei, &bars);
        assert_eq!(split.len(), 2);
        let (from_ms, to_ms, rows, _, _) = profile(&split[0]);
        assert_eq!((from_ms, to_ms), (start, start + 2 * HOUR_MS));
        // Session one spans 10..12 in rows of height 1: 100 in row 0, 50 in row 1.
        assert_eq!(rows[0].up_volume, 100.0);
        assert_eq!(rows[1].up_volume, 50.0);
        let (from_ms, to_ms, rows, poc, _) = profile(&split[1]);
        assert_eq!((from_ms, to_ms), (start + 2 * HOUR_MS, start + 4 * HOUR_MS));
        assert_eq!((rows[0].low, rows[1].high), (12.0, 14.0));
        assert_eq!(poc, 0);
        let utc = drawings("vpsv", &[("rows", 2.into())], &hourly(TimeZone::UTC), &bars);
        assert_eq!(utc.len(), 1);
        assert_drawings_incremental("vpsv", &[("rows", 2.into())], &taipei, &bars);
    }

    /// Checks that sessions without volume draw nothing and do not block others.
    #[test]
    fn vpsv_skips_sessions_without_volume() {
        let bars = [
            bar(JAN_1_2024_MS, 1.0, 2.0, 1.0, 2.0, NA),
            bar(JAN_1_2024_MS + DAY_MS, 1.0, 1.0, 1.0, 1.0, 3.0),
        ];
        let context = context_in(TimeZone::UTC);
        let drawn = drawings("vpsv", &[], &context, &bars);
        assert_eq!(drawn.len(), 1);
        let (_, _, rows, poc, value_area) = profile(&drawn[0]);
        assert_eq!(rows[0].up_volume, 3.0);
        assert_eq!((poc, value_area), (0, (0, 0)));
        assert!(drawings("vpsv", &[], &context, &[]).is_empty());
        assert_drawings_incremental("vpsv", &[], &context, &bars);
    }

    /// Checks the mean close, its span and the missing-close rule.
    #[test]
    fn vap_draws_the_mean_close() {
        // Closes 10, 13, missing, 16 -> mean of finite closes (10 + 13 + 16) / 3 = 13.
        let bars = [
            bar(0, 10.0, 11.0, 9.0, 10.0, 1.0),
            bar(MINUTE_MS, 10.0, 14.0, 9.0, 13.0, 1.0),
            bar(2 * MINUTE_MS, 13.0, 14.0, 12.0, NA, 1.0),
            bar(3 * MINUTE_MS, 13.0, 17.0, 12.0, 16.0, NA),
        ];
        let context = context_in(TimeZone::UTC);
        let drawn = drawings("vap", &[], &context, &bars);
        assert_eq!(drawn.len(), 2);
        match &drawn[0] {
            Drawing::Line {
                from_ms,
                from_price,
                to_ms,
                to_price,
                ..
            } => {
                assert_eq!((*from_ms, *to_ms), (0, 4 * MINUTE_MS));
                assert_eq!((*from_price, *to_price), (13.0, 13.0));
            }
            other => panic!("expected a line, got {other:?}"),
        }
        assert!(
            matches!(&drawn[1], Drawing::Label { price, text, .. } if *price == 13.0 && text == "VAP")
        );
        // A flat series draws at its price; no finite close draws nothing.
        let flat = [bar(0, 5.0, 5.0, 5.0, 5.0, 0.0)];
        assert!(
            matches!(&drawings("vap", &[], &context, &flat)[0], Drawing::Line { from_price, .. } if *from_price == 5.0)
        );
        assert!(drawings("vap", &[], &context, &[]).is_empty());
        assert!(drawings("vap", &[], &context, &bars[2..3]).is_empty());
        assert_drawings_incremental("vap", &[], &context, &bars);
    }

    /// Returns daily seasonality test bars: 2023-12-15 opening and closing at
    /// 100, January 2024 closes 110 then 120, 2024-02-10 at 90 and
    /// 2025-01-05 at 99.
    fn season_bars() -> Vec<Bar> {
        [
            (utc_day(2023, 12, 15), 100.0, 100.0),
            (utc_day(2024, 1, 10), 100.0, 110.0),
            (utc_day(2024, 1, 20), 110.0, 120.0),
            (utc_day(2024, 2, 10), 120.0, 90.0),
            (utc_day(2025, 1, 5), 90.0, 99.0),
        ]
        .iter()
        .map(|&(time_ms, open, close)| {
            bar(time_ms, open, open.max(close), open.min(close), close, 1.0)
        })
        .collect()
    }

    /// Checks monthly returns, the year column, averages and counts.
    #[test]
    fn seasonality_tabulates_monthly_returns() {
        // 2023: Dec from its open 100 -> 0%; year from that open -> 0%.
        // 2024: Jan 120/100 -> +20%; Feb 90/120 -> -25%; year 90/100 -> -10%.
        // 2025: Jan 99/90 -> +10%; year 99/90 -> +10%.
        // Averages: Jan (10 + 20) / 2 = 15%, Feb -25%, Dec 0%, year 0%.
        // Up/down: Jan 2/0, Feb 0/1, Dec 0/0 (zero is neither), year 1/1.
        let daily = Context {
            interval_ms: DAY_MS,
            time_zone: TimeZone::fixed(offset(-5)),
        };
        let drawn = drawings("seasonality", &[], &daily, &season_bars());
        assert_eq!(drawn.len(), 1);
        let (header, rows) = table(&drawn[0]);
        assert_eq!(header.len(), 14);
        assert_eq!(
            (header[0].as_str(), header[1].as_str(), header[13].as_str()),
            ("Date", "Jan", "Year")
        );
        assert_eq!(rows.len(), 5);
        assert!(rows.iter().all(|row| row.len() == 14));
        assert_eq!(rows[0][0], "2025");
        assert_eq!(
            (
                rows[0][1].as_str(),
                rows[0][2].as_str(),
                rows[0][13].as_str()
            ),
            ("10.00%", "—", "10.00%")
        );
        assert_eq!(rows[1][0], "2024");
        assert_eq!(
            (
                rows[1][1].as_str(),
                rows[1][2].as_str(),
                rows[1][13].as_str()
            ),
            ("20.00%", "-25.00%", "-10.00%")
        );
        assert_eq!(
            (
                rows[2][0].as_str(),
                rows[2][12].as_str(),
                rows[2][13].as_str()
            ),
            ("2023", "0.00%", "0.00%")
        );
        assert_eq!(
            [
                rows[3][0].as_str(),
                &rows[3][1],
                &rows[3][2],
                &rows[3][3],
                &rows[3][12],
                &rows[3][13]
            ],
            ["Average", "15.00%", "-25.00%", "—", "0.00%", "0.00%"]
        );
        assert_eq!(
            [
                rows[4][0].as_str(),
                &rows[4][1],
                &rows[4][2],
                &rows[4][3],
                &rows[4][12],
                &rows[4][13]
            ],
            ["Up / down", "2/0", "0/1", "0/0", "0/0", "1/1"]
        );
        // Two years drop 2023, so December has no average.
        let recent = drawings(
            "seasonality",
            &[("years", 2.into())],
            &daily,
            &season_bars(),
        );
        let (_, rows) = table(&recent[0]);
        assert_eq!(rows.len(), 4);
        assert_eq!((rows[2][12].as_str(), rows[2][13].as_str()), ("—", "0.00%"));
        assert_drawings_incremental("seasonality", &[], &daily, &season_bars());
    }

    /// Checks warmup, flat and zero prices, missing closes and intraday months
    /// in the exchange time zone.
    #[test]
    fn seasonality_handles_degenerate_input() {
        let context = context_in(TimeZone::fixed(offset(-5)));
        assert!(drawings("seasonality", &[], &context, &[]).is_empty());
        // 2024-02-01 03:00 UTC is still 31 January at UTC-5, so the close of
        // 110 belongs to January (+10% from the open of 100) and February is
        // measured from it: 121/110 -> +10%.
        let intraday = [
            bar(utc_day(2024, 1, 15), 100.0, 100.0, 100.0, 100.0, 1.0),
            bar(
                utc_day(2024, 2, 1) + 3 * HOUR_MS,
                100.0,
                110.0,
                100.0,
                110.0,
                1.0,
            ),
            bar(
                utc_day(2024, 2, 1) + 6 * HOUR_MS,
                110.0,
                121.0,
                110.0,
                NA,
                1.0,
            ),
            bar(utc_day(2024, 2, 2), 110.0, 121.0, 110.0, 121.0, 1.0),
        ];
        let drawn = drawings("seasonality", &[], &context, &intraday);
        let (_, rows) = table(&drawn[0]);
        assert_eq!(
            (
                rows[0][1].as_str(),
                rows[0][2].as_str(),
                rows[0][13].as_str()
            ),
            ("10.00%", "10.00%", "21.00%")
        );
        // A flat series has 0% everywhere; a zero base leaves returns missing.
        // Noon UTC keeps both bars in their UTC month at UTC-5.
        let noon = 12 * HOUR_MS;
        let flat = [
            bar(utc_day(2024, 1, 1) + noon, 5.0, 5.0, 5.0, 5.0, 0.0),
            bar(utc_day(2024, 2, 1) + noon, 5.0, 5.0, 5.0, 5.0, 0.0),
        ];
        let flat_drawn = drawings("seasonality", &[], &context, &flat);
        let (_, rows) = table(&flat_drawn[0]);
        assert_eq!(
            (rows[0][1].as_str(), rows[0][2].as_str()),
            ("0.00%", "0.00%")
        );
        assert_eq!(rows[2][1], "0/0");
        let zero = [bar(utc_day(2024, 1, 1) + noon, 0.0, 1.0, 0.0, 1.0, 0.0)];
        let zero_drawn = drawings("seasonality", &[], &context, &zero);
        let (_, rows) = table(&zero_drawn[0]);
        assert_eq!((rows[0][1].as_str(), rows[1][1].as_str()), ("—", "—"));
        assert_drawings_incremental("seasonality", &[], &context, &intraday);
    }
}
