// SPDX-License-Identifier: AGPL-3.0-only
//! Calendar studies: Moon Phases and Trading Sessions.
//!
//! Moon phases follow Jean Meeus, *Astronomical Algorithms* (2nd ed.,
//! 1998), chapter 49, with all periodic and planetary terms for new and
//! full moons; the result is accurate to well under a minute of dynamical
//! time, and the roughly one-minute difference to UTC (Delta T) is ignored.
//!
//! Specification: OpenTern v0.3.15 crates/series/src/builtins/wave2.rs (MIT).
//! Implementation written from the published definitions.

use super::{hex, is_intraday, spec, styled, transparent};
use crate::bar::Bar;
use crate::spec::{Category, Placement, PlotStyle, Rgba, line};
use crate::study::{Builtin, Context, Step, Study};
use crate::{Params, clone_checkpoint, ta};
use jiff::Timestamp;
use jiff::civil::Weekday;
use jiff::tz::TimeZone;

/// Mean length of a synodic month in days.
const SYNODIC_MONTH_DAYS: f64 = 29.530_588_861;
/// Julian Ephemeris Day of the mean new moon of lunation 0 (2000-01-06).
const LUNATION_ZERO_JDE: f64 = 2_451_550.097_66;
/// Julian Day of the Unix epoch, 1970-01-01 00:00 UTC.
const UNIX_EPOCH_JD: f64 = 2_440_587.5;
/// One day in milliseconds.
const DAY_MS: f64 = 86_400_000.0;

/// Returns the sine of `degrees`.
fn sin_deg(degrees: f64) -> f64 {
    degrees.to_radians().sin()
}

/// Periodic-term coefficients for a new moon (first) and a full moon
/// (second), with the power of the eccentricity factor `E` each carries
/// and the multiples of `M`, `M'`, `F` and `Omega` in its argument
/// (Meeus, chapter 49).
const PHASE_TERMS: [(f64, f64, i32, [f64; 4]); 25] = [
    (-0.407_20, -0.406_14, 0, [0.0, 1.0, 0.0, 0.0]),
    (0.172_41, 0.173_02, 1, [1.0, 0.0, 0.0, 0.0]),
    (0.016_08, 0.016_14, 0, [0.0, 2.0, 0.0, 0.0]),
    (0.010_39, 0.010_43, 0, [0.0, 0.0, 2.0, 0.0]),
    (0.007_39, 0.007_34, 1, [-1.0, 1.0, 0.0, 0.0]),
    (-0.005_14, -0.005_15, 1, [1.0, 1.0, 0.0, 0.0]),
    (0.002_08, 0.002_09, 2, [2.0, 0.0, 0.0, 0.0]),
    (-0.001_11, -0.001_11, 0, [0.0, 1.0, -2.0, 0.0]),
    (-0.000_57, -0.000_57, 0, [0.0, 1.0, 2.0, 0.0]),
    (0.000_56, 0.000_56, 1, [1.0, 2.0, 0.0, 0.0]),
    (-0.000_42, -0.000_42, 0, [0.0, 3.0, 0.0, 0.0]),
    (0.000_42, 0.000_42, 1, [1.0, 0.0, 2.0, 0.0]),
    (0.000_38, 0.000_38, 1, [1.0, 0.0, -2.0, 0.0]),
    (-0.000_24, -0.000_24, 1, [-1.0, 2.0, 0.0, 0.0]),
    (-0.000_17, -0.000_17, 0, [0.0, 0.0, 0.0, 1.0]),
    (-0.000_07, -0.000_07, 0, [2.0, 1.0, 0.0, 0.0]),
    (0.000_04, 0.000_04, 0, [0.0, 2.0, -2.0, 0.0]),
    (0.000_04, 0.000_04, 0, [3.0, 0.0, 0.0, 0.0]),
    (0.000_03, 0.000_03, 0, [1.0, 1.0, -2.0, 0.0]),
    (0.000_03, 0.000_03, 0, [0.0, 2.0, 2.0, 0.0]),
    (-0.000_03, -0.000_03, 0, [1.0, 1.0, 2.0, 0.0]),
    (0.000_03, 0.000_03, 0, [-1.0, 1.0, 2.0, 0.0]),
    (-0.000_02, -0.000_02, 0, [-1.0, 1.0, -2.0, 0.0]),
    (-0.000_02, -0.000_02, 0, [1.0, 3.0, 0.0, 0.0]),
    (0.000_02, 0.000_02, 0, [0.0, 4.0, 0.0, 0.0]),
];

/// Planetary-argument terms shared by all phases: coefficient, and the
/// constant and per-lunation rate of the argument in degrees (Meeus,
/// chapter 49). The first argument also has a `T^2` term, applied apart.
const PLANETARY_TERMS: [(f64, f64, f64); 14] = [
    (0.000_325, 299.77, 0.107_408),
    (0.000_165, 251.88, 0.016_321),
    (0.000_164, 251.83, 26.651_886),
    (0.000_126, 349.42, 36.412_478),
    (0.000_110, 84.66, 18.206_239),
    (0.000_062, 141.74, 53.303_771),
    (0.000_060, 207.14, 2.453_732),
    (0.000_056, 154.84, 7.306_860),
    (0.000_047, 34.52, 27.261_239),
    (0.000_042, 207.19, 0.121_824),
    (0.000_040, 291.34, 1.844_379),
    (0.000_037, 161.72, 24.198_154),
    (0.000_035, 239.56, 25.513_099),
    (0.000_023, 331.55, 3.592_518),
];

/// Returns the Julian Ephemeris Day of the true new moon of lunation
/// `lunation` (0 is 2000-01-06), or of the following full moon when `full`.
fn phase_jde(lunation: i64, full: bool) -> f64 {
    let k = lunation as f64 + if full { 0.5 } else { 0.0 };
    let t = k / 1236.85;
    let (t2, t3, t4) = (t * t, t * t * t, t * t * t * t);
    let mean = LUNATION_ZERO_JDE + SYNODIC_MONTH_DAYS * k + 0.000_154_37 * t2 - 0.000_000_150 * t3
        + 0.000_000_000_73 * t4;
    let e = 1.0 - 0.002_516 * t - 0.000_007_4 * t2;
    let sun_anomaly = 2.5534 + 29.105_356_70 * k - 0.000_001_4 * t2 - 0.000_000_11 * t3;
    let moon_anomaly =
        201.5643 + 385.816_935_28 * k + 0.010_758_2 * t2 + 0.000_012_38 * t3 - 0.000_000_058 * t4;
    let latitude =
        160.7108 + 390.670_502_84 * k - 0.001_611_8 * t2 - 0.000_002_27 * t3 + 0.000_000_011 * t4;
    let node = 124.7746 - 1.563_755_88 * k + 0.002_067_2 * t2 + 0.000_002_15 * t3;
    let arguments = [sun_anomaly, moon_anomaly, latitude, node];
    let periodic: f64 = PHASE_TERMS
        .iter()
        .map(|&(new_coefficient, full_coefficient, e_power, multiples)| {
            let coefficient = if full {
                full_coefficient
            } else {
                new_coefficient
            };
            let angle: f64 = multiples
                .iter()
                .zip(arguments)
                .map(|(multiple, argument)| multiple * argument)
                .sum();
            coefficient * e.powi(e_power) * sin_deg(angle)
        })
        .sum();
    let planetary: f64 = PLANETARY_TERMS
        .iter()
        .enumerate()
        .map(|(index, &(coefficient, constant, rate))| {
            let quadratic = if index == 0 { -0.009_173 * t2 } else { 0.0 };
            coefficient * sin_deg(constant + rate * k + quadratic)
        })
        .sum();
    mean + periodic + planetary
}

/// Returns the time of a phase as UTC epoch milliseconds, treating the
/// dynamical time `jde` as UTC.
fn jde_to_ms(jde: f64) -> i64 {
    ((jde - UNIX_EPOCH_JD) * DAY_MS).round() as i64
}

/// A new or full moon.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Phase {
    /// Time in UTC epoch milliseconds.
    time_ms: i64,
    /// Whether it is a full moon rather than a new moon.
    full: bool,
}

/// Returns the first new or full moon at or after `time_ms`.
fn first_phase_from(time_ms: i64) -> Phase {
    let days = time_ms as f64 / DAY_MS - (LUNATION_ZERO_JDE - UNIX_EPOCH_JD);
    // Start a whole half-lunation early; true phases stray under a day
    // from the mean, so a few steps always reach `time_ms`.
    let first = (days / SYNODIC_MONTH_DAYS * 2.0).floor() as i64 - 2;
    let mut phase = Phase {
        time_ms: i64::MIN,
        full: false,
    };
    for half in first..first.saturating_add(8) {
        let full = half.rem_euclid(2) == 1;
        phase = Phase {
            time_ms: jde_to_ms(phase_jde(half.div_euclid(2), full)),
            full,
        };
        if phase.time_ms >= time_ms {
            break;
        }
    }
    phase
}

/// Moon Phases: a marker on the bar during which a new or full moon occurs.
#[derive(Clone)]
struct MoonPhases {
    /// Nominal bar width, or zero when unknown.
    interval_ms: i64,
    /// Start of the previous bar, used as the width estimate when unknown.
    previous_start: Option<i64>,
    /// The next phase not yet marked, once computed.
    next: Option<Phase>,
}

impl Study for MoonPhases {
    /// Returns one in the new-moon or full-moon plot when a phase falls in
    /// `bar`, otherwise missing values.
    fn update(&mut self, bar: &Bar) -> Step {
        let start = bar.time_ms;
        // Without a nominal width the previous bar's width stands in; the
        // first bar then has none and is never marked.
        let width = if self.interval_ms > 0 {
            self.interval_ms
        } else {
            self.previous_start
                .map_or(0, |previous| start.saturating_sub(previous).max(0))
        };
        self.previous_start = Some(start);
        let phase = match self.next {
            Some(phase) if phase.time_ms >= start => phase,
            _ => first_phase_from(start),
        };
        let mut values = vec![ta::NA, ta::NA];
        if phase.time_ms < start.saturating_add(width) {
            values[usize::from(phase.full)] = 1.0;
            self.next = Some(first_phase_from(phase.time_ms.saturating_add(1)));
        } else {
            self.next = Some(phase);
        }
        Step::of(values)
    }

    clone_checkpoint!();
}

/// Creates a Moon Phases study for the bar width of `context`; `params` is unused.
fn create_moon(_params: &Params, context: &Context) -> Box<dyn Study> {
    Box::new(MoonPhases {
        interval_ms: context.interval_ms,
        previous_start: None,
        next: None,
    })
}

/// One regular trading session in its own city's local time.
#[derive(Clone)]
struct Session {
    /// Local time zone of the session's city.
    zone: TimeZone,
    /// Opening time in minutes after local midnight, inclusive.
    open_minute: i32,
    /// Closing time in minutes after local midnight, exclusive.
    close_minute: i32,
}

impl Session {
    /// Returns a session in the zone described by the POSIX TZ string
    /// `posix` from `open_minute` to `close_minute` local time.
    ///
    /// The crate carries no time-zone database, so each city's current
    /// daylight-saving rule is written as a POSIX string; UTC is the
    /// fallback should one ever fail to parse.
    fn new(posix: &str, open_minute: i32, close_minute: i32) -> Self {
        Self {
            zone: TimeZone::posix(posix).unwrap_or(TimeZone::UTC),
            open_minute,
            close_minute,
        }
    }

    /// Returns whether the instant `timestamp` falls within the session on
    /// a local weekday.
    fn contains(&self, timestamp: Timestamp) -> bool {
        let local = self.zone.to_datetime(timestamp);
        if matches!(local.weekday(), Weekday::Saturday | Weekday::Sunday) {
            return false;
        }
        let minute = i32::from(local.hour()) * 60 + i32::from(local.minute());
        (self.open_minute..self.close_minute).contains(&minute)
    }
}

/// Trading Sessions: background shading during the regular hours of
/// Tokyo, London and New York.
///
/// Each session keeps its own city's clock rather than the chart's exchange
/// time zone, since that is what defines it; a bar is shaded when it opens
/// within the session.
#[derive(Clone)]
struct TradingSessions {
    /// Whether bars are intraday; daily and longer bars are never shaded.
    intraday: bool,
    /// The sessions, in plot order.
    sessions: Vec<Session>,
}

impl Study for TradingSessions {
    /// Returns one for each session `bar` opens in, otherwise missing.
    fn update(&mut self, bar: &Bar) -> Step {
        let timestamp = Timestamp::from_millisecond(bar.time_ms)
            .ok()
            .filter(|_| self.intraday);
        Step::of(
            self.sessions
                .iter()
                .map(|session| match timestamp {
                    Some(timestamp) if session.contains(timestamp) => 1.0,
                    _ => ta::NA,
                })
                .collect(),
        )
    }

    clone_checkpoint!();
}

/// Creates a Trading Sessions study for the bar width of `context`;
/// `params` is unused.
fn create_sessions(_params: &Params, context: &Context) -> Box<dyn Study> {
    Box::new(TradingSessions {
        intraday: is_intraday(context),
        sessions: vec![
            Session::new("JST-9", 9 * 60, 15 * 60),
            Session::new("GMT0BST,M3.5.0/1,M10.5.0", 8 * 60, 16 * 60 + 30),
            Session::new("EST5EDT,M3.2.0,M11.1.0", 9 * 60 + 30, 16 * 60),
        ],
    })
}

/// Shading of the Tokyo session.
const TOKYO: Rgba = transparent(hex(0xf23645), 92);
/// Shading of the London session.
const LONDON: Rgba = transparent(hex(0x2962ff), 92);
/// Shading of the New York session.
const NEW_YORK: Rgba = transparent(hex(0x089981), 92);

/// Returns the built-ins of this module.
pub(super) fn builtins() -> Vec<Builtin> {
    vec![
        Builtin {
            spec: spec(
                "moon",
                "Moon Phases",
                "Moon",
                Category::Trend,
                Placement::Overlay,
                Vec::new(),
                vec![
                    styled(
                        line("new_moon", "New Moon", hex(0x363a45)),
                        PlotStyle::Shape,
                    ),
                    styled(
                        line("full_moon", "Full Moon", hex(0xffeb3b)),
                        PlotStyle::Shape,
                    ),
                ],
            ),
            create: create_moon,
        },
        Builtin {
            spec: spec(
                "sessions",
                "Trading Sessions",
                "Sessions",
                Category::Trend,
                Placement::Overlay,
                Vec::new(),
                vec![
                    styled(line("tokyo", "Tokyo", TOKYO), PlotStyle::Background),
                    styled(line("london", "London", LONDON), PlotStyle::Background),
                    styled(
                        line("new_york", "New York", NEW_YORK),
                        PlotStyle::Background,
                    ),
                ],
            ),
            create: create_sessions,
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::super::test_support::run_in;
    use super::*;
    use crate::families::testing::{assert_incremental_matches_batch, run};

    /// Returns the UTC epoch milliseconds of `date` (`YYYY-MM-DD`) at
    /// `hour`:`minute` UTC.
    fn utc_ms(date: &str, hour: i8, minute: i8) -> i64 {
        let date: jiff::civil::Date = date.parse().expect("valid test date");
        date.at(hour, minute, 0, 0)
            .to_zoned(TimeZone::UTC)
            .expect("representable test time")
            .timestamp()
            .as_millisecond()
    }

    /// Returns bars starting at each of `starts`.
    fn bars_at(starts: &[i64]) -> Vec<Bar> {
        starts
            .iter()
            .map(|&start| Bar::new(start, 1.0, 1.0, 1.0, 1.0, 1.0))
            .collect()
    }

    /// Checks Meeus's worked example and published phase times.
    #[test]
    fn phases_match_published_times() {
        // Meeus, example 49.a: the new moon of 1977 February, k = -283,
        // at JDE 2443192.65118.
        assert!((phase_jde(-283, false) - 2_443_192.651_18).abs() < 1e-5);
        // Published UTC times; Delta T and rounding stay within two minutes.
        for (expected, full) in [
            (utc_ms("2000-01-06", 18, 14), false),
            (utc_ms("2000-01-21", 4, 40), true),
            (utc_ms("2024-01-11", 11, 57), false),
            (utc_ms("2024-01-25", 17, 54), true),
        ] {
            let phase = first_phase_from(expected - 3 * 86_400_000);
            assert_eq!(phase.full, full);
            assert!(
                (phase.time_ms - expected).abs() < 2 * 60_000,
                "{} vs {expected}",
                phase.time_ms
            );
        }
    }

    /// Checks that daily bars are marked on the days of the phases.
    #[test]
    fn moon_marks_the_bar_containing_each_phase() {
        let day = 86_400_000;
        let start = utc_ms("2024-01-01", 0, 0);
        let bars = bars_at(&(0..45).map(|index| start + index * day).collect::<Vec<_>>());
        let daily = Context {
            interval_ms: day,
            ..Context::default()
        };
        let output = run_in("moon", &[], &daily, &bars);
        let marked = |plot: usize| -> Vec<usize> {
            (0..bars.len())
                .filter(|&index| output.plots[plot][index] == 1.0)
                .collect()
        };
        // New moons on Jan 11 and Feb 9 (22:59 UTC); full moon on Jan 25.
        assert_eq!(marked(0), [10, 39]);
        assert_eq!(marked(1), [24]);
        // Without a bar width the first bar cannot be judged.
        let irregular = run_in("moon", &[], &Context::default(), &bars);
        assert_eq!(irregular.plots[0][10], 1.0);
        assert!(irregular.plots[0][0].is_nan());
    }

    /// Checks the minute bar of a new moon and agreement between streaming
    /// and batch runs.
    #[test]
    fn moon_marks_one_minute_bar() {
        let phase = first_phase_from(utc_ms("2024-01-11", 11, 0));
        let first = phase.time_ms - phase.time_ms.rem_euclid(60_000) - 5 * 60_000;
        let bars = bars_at(
            &(0..10)
                .map(|index| first + index * 60_000)
                .collect::<Vec<_>>(),
        );
        let output = run("moon", &[], &bars);
        let marked: Vec<usize> = (0..bars.len())
            .filter(|&index| output.plots[0][index] == 1.0)
            .collect();
        assert_eq!(marked, [5]);
        assert!(output.plots[1].iter().all(|value| value.is_nan()));
        assert_incremental_matches_batch("moon", &[], &bars);
    }

    /// Checks session shading in winter and summer time, on weekends and
    /// on daily bars.
    #[test]
    fn sessions_shade_regular_hours_in_city_time() {
        let starts = [
            utc_ms("2024-01-03", 0, 0),   // Tokyo 09:00
            utc_ms("2024-01-03", 6, 0),   // Tokyo 15:00, closed
            utc_ms("2024-01-03", 8, 0),   // London 08:00 GMT
            utc_ms("2024-01-03", 14, 30), // London and New York 09:30 EST
            utc_ms("2024-01-03", 16, 30), // London 16:30, closed
            utc_ms("2024-07-03", 7, 0),   // London 08:00 BST
            utc_ms("2024-07-03", 13, 30), // New York 09:30 EDT
            utc_ms("2024-07-03", 20, 0),  // New York 16:00, closed
            utc_ms("2024-01-06", 1, 0),   // Saturday everywhere
        ];
        let bars = bars_at(&starts);
        let output = run("sessions", &[], &bars);
        let shaded = |plot: usize| -> Vec<bool> {
            output.plots[plot]
                .iter()
                .map(|value| *value == 1.0)
                .collect()
        };
        assert_eq!(
            shaded(0),
            [true, false, false, false, false, false, false, false, false]
        );
        assert_eq!(
            shaded(1),
            [false, false, true, true, false, true, true, false, false]
        );
        assert_eq!(
            shaded(2),
            [false, false, false, true, true, false, true, false, false]
        );
        let daily = Context {
            interval_ms: 86_400_000,
            ..Context::default()
        };
        let output = run_in("sessions", &[], &daily, &bars);
        assert!(output.plots.iter().flatten().all(|value| value.is_nan()));
        assert_incremental_matches_batch("sessions", &[], &bars);
    }
}
