// SPDX-License-Identifier: AGPL-3.0-only
//! Additional oscillators, volatility, volume, calendar and session studies.
//!
//! The family is split by subject: [`averages`] (ribbon and median),
//! [`calendar`] (moon phases and trading sessions), [`oscillators`],
//! [`trend`], [`volatility`] and [`volume`]. This module holds the
//! declaration helpers and the exchange-day clock they share.
//!
//! Specification: OpenTern v0.3.15 crates/series/src/builtins/wave2.rs (MIT).
//! Implementation written from the published definitions.

mod averages;
mod calendar;
mod oscillators;
mod trend;
mod volatility;
mod volume;

use crate::spec::{
    Category, FillSpec, Format, InputSpec, LevelSpec, Placement, PlotSpec, PlotStyle, Rgba, Spec,
    level, palette,
};
use crate::study::{Builtin, Context};
use jiff::Timestamp;
use jiff::civil::Date;
use jiff::tz::TimeZone;

/// One day in milliseconds; bars at least this wide are not intraday.
const DAY_MS: i64 = 86_400_000;

/// Returns the opaque color written `0xRRGGBB` as `rgb`.
const fn hex(rgb: u32) -> Rgba {
    Rgba((rgb << 8) | 0xff)
}

/// Returns `color` with `transparency` percent (0 opaque, 100 invisible),
/// the way charting scripts specify translucent colors.
const fn transparent(color: Rgba, transparency: u32) -> Rgba {
    let transparency = if transparency > 100 {
        100
    } else {
        transparency
    };
    color.with_alpha((((100 - transparency) * 255 + 50) / 100) as u8)
}

/// Color of outer reference levels.
const LEVEL: Rgba = palette::GRAY;
/// Color of middle and zero reference levels.
const MID: Rgba = transparent(palette::GRAY, 50);
/// Light blue fill between oscillator bands.
const BLUE_BAND: Rgba = transparent(hex(0x2196f3), 90);
/// Teal used for up states.
const TEAL: Rgba = hex(0x22ab94);
/// Leaf green used for signal lines.
const LEAF: Rgba = hex(0x43a047);

/// Returns a spec with no levels or fills whose number format follows its
/// `placement`: price precision on the price pane, two decimals in a pane.
fn spec(
    id: &'static str,
    name: &'static str,
    short_name: &'static str,
    category: Category,
    placement: Placement,
    inputs: Vec<InputSpec>,
    plots: Vec<PlotSpec>,
) -> Spec {
    Spec {
        id,
        name,
        short_name,
        category,
        placement,
        format: match placement {
            Placement::Overlay => Format::Price,
            Placement::Pane => Format::Fixed { precision: 2 },
        },
        inputs,
        plots,
        levels: Vec::new(),
        fills: Vec::new(),
    }
}

/// Returns `plot` drawn with `style`.
fn styled(plot: PlotSpec, style: PlotStyle) -> PlotSpec {
    PlotSpec { style, ..plot }
}

/// Returns the three dashed bands of a bounded oscillator at `upper`,
/// `middle` and `lower`, with a `fill` between the outer two.
fn bands(upper: f64, middle: f64, lower: f64, fill: Rgba) -> (Vec<LevelSpec>, Vec<FillSpec>) {
    (
        vec![
            level("Upper Band", upper, LEVEL),
            level("Middle Band", middle, MID),
            level("Lower Band", lower, LEVEL),
        ],
        vec![FillSpec::Levels {
            upper: 0,
            lower: 2,
            color: fill,
        }],
    )
}

/// Returns the dashed zero line of an unbounded oscillator.
fn zero_line() -> LevelSpec {
    level("Zero Line", 0.0, MID)
}

/// Returns whether bars in `context` are narrower than a day.
///
/// An unknown bar width (zero) counts as intraday: session-anchored studies
/// then reset on exchange-day changes, which is also right for daily bars
/// except for the reset itself.
fn is_intraday(context: &Context) -> bool {
    context.interval_ms < DAY_MS
}

/// Detects the first bar of each exchange trading day.
#[derive(Clone, Debug)]
struct SessionClock {
    /// Exchange time zone whose calendar dates delimit days.
    time_zone: TimeZone,
    /// Whether bars are intraday; otherwise every bar starts a session.
    intraday: bool,
    /// Whether a bar has been seen.
    started: bool,
    /// Exchange date of the previous bar, if its time was representable.
    last_date: Option<Date>,
}

impl SessionClock {
    /// Returns a clock for the exchange time zone and bar width of `context`.
    fn new(context: &Context) -> Self {
        Self {
            time_zone: context.time_zone.clone(),
            intraday: is_intraday(context),
            started: false,
            last_date: None,
        }
    }

    /// Consumes a bar starting at `time_ms` and returns whether it opens a
    /// new exchange day: the first bar, a change of exchange date, or any
    /// bar of a daily or longer chart.
    fn starts_session(&mut self, time_ms: i64) -> bool {
        let date = Timestamp::from_millisecond(time_ms)
            .ok()
            .map(|timestamp| self.time_zone.to_datetime(timestamp).date());
        let new = !self.intraday || !self.started || date != self.last_date;
        self.started = true;
        self.last_date = date;
        new
    }
}

/// Returns the built-ins of this family.
pub(crate) fn builtins() -> Vec<Builtin> {
    [
        averages::builtins(),
        calendar::builtins(),
        oscillators::builtins(),
        trend::builtins(),
        volatility::builtins(),
        volume::builtins(),
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// Bars and runners shared by this family's tests.
#[cfg(test)]
mod test_support {
    use crate::bar::Bar;
    use crate::families::testing::MINUTE_MS;
    use crate::params::Value;
    use crate::study::{Context, Output, run_batch};

    /// Start of 2024-01-01 in UTC epoch milliseconds.
    pub(super) const START_MS: i64 = 1_704_067_200_000;

    /// Returns one-minute bars from 2024-01-01 UTC with each `(high, low,
    /// close)` of `rows`, opening at the previous close and trading 100.
    pub(super) fn hlc_bars(rows: &[(f64, f64, f64)]) -> Vec<Bar> {
        let mut previous = rows.first().map_or(0.0, |row| row.2);
        rows.iter()
            .enumerate()
            .map(|(index, &(high, low, close))| {
                let open = previous;
                previous = close;
                Bar::new(
                    START_MS + index as i64 * MINUTE_MS,
                    open,
                    high,
                    low,
                    close,
                    100.0,
                )
            })
            .collect()
    }

    /// Returns one-minute bars whose open, high, low and close all equal
    /// each `(price, volume)` of `rows`.
    pub(super) fn flat_bars(rows: &[(f64, f64)]) -> Vec<Bar> {
        rows.iter()
            .enumerate()
            .map(|(index, &(price, volume))| {
                Bar::new(
                    START_MS + index as i64 * MINUTE_MS,
                    price,
                    price,
                    price,
                    price,
                    volume,
                )
            })
            .collect()
    }

    /// Runs built-in `id` over `bars` with `overrides` in `context`.
    ///
    /// # Panics
    ///
    /// Panics if `id` is unregistered or an override is invalid.
    pub(super) fn run_in(
        id: &str,
        overrides: &[(&str, Value)],
        context: &Context,
        bars: &[Bar],
    ) -> Output {
        let builtin = crate::by_id(id).unwrap_or_else(|| panic!("`{id}` is not registered"));
        run_batch(builtin, overrides, context, bars).expect("valid test overrides")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spec::PlotOffset;

    /// Checks that the family registers exactly its 28 IDs, each once.
    #[test]
    fn registers_exactly_the_family_ids() {
        let mut ids: Vec<&str> = builtins().iter().map(|builtin| builtin.spec.id).collect();
        ids.sort_unstable();
        assert_eq!(
            ids,
            [
                "adr",
                "chaikin_osc",
                "chop_zone",
                "ckstop",
                "crsi",
                "fractals",
                "kvo",
                "ma_ribbon",
                "majority_rule",
                "median",
                "moon",
                "net_volume",
                "pivots_hl",
                "rci",
                "rci_ribbon",
                "rvgi",
                "rvi",
                "sessions",
                "smi",
                "smi_ergodic",
                "smi_ergodic_osc",
                "stderr",
                "stderr_bands",
                "trend_strength",
                "twap",
                "volatility_stop",
                "volume_24h",
                "woodies_cci",
            ]
        );
    }

    /// Checks that fills, offsets and plot IDs refer to declared items and
    /// that each input default passes its own validation.
    #[test]
    fn specs_are_self_consistent() {
        for builtin in builtins() {
            let spec = &builtin.spec;
            for fill in &spec.fills {
                let (upper, lower, count) = match fill {
                    FillSpec::Plots { upper, lower, .. } => (*upper, *lower, spec.plots.len()),
                    FillSpec::Levels { upper, lower, .. } => (*upper, *lower, spec.levels.len()),
                };
                assert!(upper < count && lower < count, "{}: fill", spec.id);
            }
            let mut plot_ids: Vec<&str> = spec.plots.iter().map(|plot| plot.id).collect();
            plot_ids.sort_unstable();
            plot_ids.dedup();
            assert_eq!(plot_ids.len(), spec.plots.len(), "{}: plot IDs", spec.id);
            for plot in &spec.plots {
                if let PlotOffset::Input(id) = plot.offset {
                    assert!(spec.input(id).is_some(), "{}: offset {id}", spec.id);
                }
            }
            let overrides: Vec<(&str, crate::Value)> = spec
                .inputs
                .iter()
                .map(|input| (input.id, input.default.clone()))
                .collect();
            assert!(
                crate::Params::resolve(spec, &overrides).is_ok(),
                "{}: defaults",
                spec.id
            );
        }
    }

    /// Checks the translucent color arithmetic against known alphas.
    #[test]
    fn transparency_maps_to_alpha() {
        assert_eq!(transparent(hex(0x7e57c2), 90), Rgba(0x7e57_c21a));
        assert_eq!(MID, Rgba(0x787b_8680));
        assert_eq!(transparent(hex(0x123456), 0), hex(0x123456));
        assert_eq!(transparent(hex(0x123456), 200).0 & 0xff, 0);
    }

    /// Checks exchange-day detection across midnight in the exchange zone
    /// and on daily bars.
    #[test]
    fn session_clock_follows_the_exchange_calendar() {
        let hour = 3_600_000;
        let start = test_support::START_MS;
        let new_york = Context {
            interval_ms: hour,
            time_zone: TimeZone::fixed(jiff::tz::offset(-5)),
        };
        let mut clock = SessionClock::new(&new_york);
        // 2024-01-01 03:00 and 04:00 UTC are 22:00 and 23:00 on Dec 31 in
        // New York; 05:00 UTC is midnight there.
        let starts: Vec<bool> = [3, 4, 5, 6]
            .into_iter()
            .map(|h| clock.starts_session(start + h * hour))
            .collect();
        assert_eq!(starts, [true, false, true, false]);
        let daily = Context {
            interval_ms: DAY_MS,
            ..Context::default()
        };
        let mut clock = SessionClock::new(&daily);
        assert!(clock.starts_session(start));
        assert!(clock.starts_session(start + hour));
    }
}
