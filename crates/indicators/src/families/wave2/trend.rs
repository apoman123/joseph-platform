// SPDX-License-Identifier: AGPL-3.0-only
//! Trend studies: Chande Kroll Stop, Chop Zone, Williams Fractals, Pivot
//! Points High Low, Trend Strength Index and Time Weighted Average Price.
//!
//! Specification: OpenTern v0.3.15 crates/series/src/builtins/wave2.rs (MIT).
//! Implementation written from the published definitions.

use super::{SessionClock, TEAL, hex, spec, styled, zero_line};
use crate::bar::{Bar, PriceSource};
use crate::spec::{
    Category, Format, Placement, PlotOffset, PlotSpec, PlotStyle, Rgba, Spec, float, int, length,
    line, palette, source,
};
use crate::study::{Builtin, Context, Step, Study};
use crate::{Params, clone_checkpoint, ta};

/// Chande and Kroll's stop: preliminary stops an ATR multiple inside the
/// rolling extremes, then the extreme of those over a second window.
#[derive(Clone)]
struct ChandeKroll {
    /// Rolling highest high over the ATR length.
    highest: ta::Extreme,
    /// Rolling lowest low over the ATR length.
    lowest: ta::Extreme,
    /// Average true range.
    atr: ta::Atr,
    /// ATR multiple.
    coefficient: f64,
    /// Highest preliminary short stop over the stop length.
    stop_short: ta::Extreme,
    /// Lowest preliminary long stop over the stop length.
    stop_long: ta::Extreme,
}

impl Study for ChandeKroll {
    /// Returns the long and short stops after `bar`.
    fn update(&mut self, bar: &Bar) -> Step {
        let atr = self.atr.update(bar.high, bar.low, bar.close);
        let first_high = self.highest.update(bar.high) - self.coefficient * atr;
        let first_low = self.lowest.update(bar.low) + self.coefficient * atr;
        Step::of(vec![
            self.stop_long.update(first_low),
            self.stop_short.update(first_high),
        ])
    }

    clone_checkpoint!();
}

/// Creates a Chande Kroll Stop from `params`; `context` is unused.
fn create_ckstop(params: &Params, _context: &Context) -> Box<dyn Study> {
    let (atr_len, stop_len) = (params.len("p"), params.len("q"));
    Box::new(ChandeKroll {
        highest: ta::Extreme::highest(atr_len),
        lowest: ta::Extreme::lowest(atr_len),
        atr: ta::Atr::new(atr_len),
        coefficient: params.float("x"),
        stop_short: ta::Extreme::highest(stop_len),
        stop_long: ta::Extreme::lowest(stop_len),
    })
}

/// Chop Zone colors from the steepest rise to the steepest fall, then the
/// flat color.
const CHOP_COLORS: [Rgba; 9] = [
    hex(0x26c6da),
    hex(0x43a047),
    hex(0xa5d6a7),
    hex(0x009688),
    hex(0xd50000),
    hex(0xe91e63),
    hex(0xff6d00),
    hex(0xffb74d),
    hex(0xfdd835),
];
/// Chop Zone lookback for the high-low range.
const CHOP_RANGE_LEN: usize = 30;
/// Chop Zone EMA length.
const CHOP_EMA_LEN: usize = 34;

/// Returns the Chop Zone angle in whole degrees of the EMA's move from
/// `previous_ema` to `ema`, scaled by the `typical` price and the range
/// between `highest` and `lowest`; rising EMAs give positive angles.
fn ema_angle(previous_ema: f64, ema: f64, typical: f64, highest: f64, lowest: f64) -> f64 {
    let span = ta::safe_div(25.0, highest - lowest) * lowest;
    let drop = ta::safe_div(previous_ema - ema, typical) * span;
    let hypotenuse = (1.0 + drop * drop).sqrt();
    // Rounded half up, as the published script does.
    let degrees = (180.0 * (1.0 / hypotenuse).acos() / std::f64::consts::PI + 0.5).floor();
    if drop > 0.0 { -degrees } else { degrees }
}

/// Returns the Chop Zone color index of `angle`.
fn chop_color_index(angle: f64) -> usize {
    match angle {
        a if a.is_nan() => 8,
        a if a >= 5.0 => 0,
        a if a >= 3.57 => 1,
        a if a >= 2.14 => 2,
        a if a >= 0.71 => 3,
        a if a <= -5.0 => 4,
        a if a <= -3.57 => 5,
        a if a <= -2.14 => 6,
        a if a <= -0.71 => 7,
        _ => 8,
    }
}

/// Chop Zone: a constant column colored by the angle of a 34-bar EMA.
#[derive(Clone)]
struct ChopZone {
    /// Rolling highest high.
    highest: ta::Extreme,
    /// Rolling lowest low.
    lowest: ta::Extreme,
    /// EMA of the close.
    ema: ta::Smooth,
    /// Previous EMA, missing before it seeds.
    previous_ema: f64,
}

impl Study for ChopZone {
    /// Returns the column, one, colored for `bar`.
    fn update(&mut self, bar: &Bar) -> Step {
        let typical = (bar.high + bar.low + bar.close) / 3.0;
        let highest = self.highest.update(bar.high);
        let lowest = self.lowest.update(bar.low);
        let ema = self.ema.update(bar.close);
        let angle = ema_angle(self.previous_ema, ema, typical, highest, lowest);
        self.previous_ema = ema;
        Step {
            values: vec![1.0],
            colors: vec![Some(CHOP_COLORS[chop_color_index(angle)])],
        }
    }

    clone_checkpoint!();
}

/// Creates a Chop Zone; `params` and `context` are unused.
fn create_chop_zone(_params: &Params, _context: &Context) -> Box<dyn Study> {
    Box::new(ChopZone {
        highest: ta::Extreme::highest(CHOP_RANGE_LEN),
        lowest: ta::Extreme::lowest(CHOP_RANGE_LEN),
        ema: ta::Smooth::ema(CHOP_EMA_LEN),
        previous_ema: ta::NA,
    })
}

/// Williams Fractals: a bar whose high (low) is strictly above (below) the
/// `n` bars on each side, reported `n` bars later once confirmed.
///
/// Equal neighbors disqualify a fractal, the strict rule of the
/// specification; some charting scripts tolerate ties.
#[derive(Clone)]
struct Fractals {
    /// Bars required on each side.
    n: usize,
    /// The last `2n + 1` highs.
    highs: ta::Window,
    /// The last `2n + 1` lows.
    lows: ta::Window,
}

impl Study for Fractals {
    /// Returns one for a confirmed down (low) and up (high) fractal `n`
    /// bars back, otherwise missing.
    fn update(&mut self, bar: &Bar) -> Step {
        self.highs.push(bar.high);
        self.lows.push(bar.low);
        if !self.highs.is_full() {
            return Step::of(vec![ta::NA, ta::NA]);
        }
        let n = self.n;
        let (high, low) = (self.highs.get(n), self.lows.get(n));
        let up = (1..=n).all(|i| high > self.highs.get(n - i) && high > self.highs.get(n + i));
        let down = (1..=n).all(|i| low < self.lows.get(n - i) && low < self.lows.get(n + i));
        let mark = |flag: bool| if flag { 1.0 } else { ta::NA };
        Step::of(vec![mark(down), mark(up)])
    }

    clone_checkpoint!();
}

/// Creates Williams Fractals from `params`; `context` is unused.
fn create_fractals(params: &Params, _context: &Context) -> Box<dyn Study> {
    let n = params.len("n");
    Box::new(Fractals {
        n,
        highs: ta::Window::new(2 * n + 1),
        lows: ta::Window::new(2 * n + 1),
    })
}

/// Returns the pivot `right` bars back in `window` (which holds
/// `left + right + 1` values), or missing.
///
/// A pivot high must exceed each of the `left` older values and be at least
/// each of the `right` newer values (a pivot low mirrors this), the
/// charting-platform pivot rule; missing neighbors never disqualify.
fn pivot(window: &ta::Window, left: usize, right: usize, high: bool) -> f64 {
    if !window.is_full() {
        return ta::NA;
    }
    let candidate = window.get(right);
    if candidate.is_nan() {
        return ta::NA;
    }
    let beats = |other: f64, strict: bool| {
        other.is_nan()
            || match (high, strict) {
                (true, true) => candidate > other,
                (true, false) => candidate >= other,
                (false, true) => candidate < other,
                (false, false) => candidate <= other,
            }
    };
    let older = (right + 1..=left + right).all(|back| beats(window.get(back), true));
    let newer = (0..right).all(|back| beats(window.get(back), false));
    if older && newer { candidate } else { ta::NA }
}

/// Pivot Points High Low: swing highs and lows confirmed `right` bars later,
/// valued at the pivot's price.
#[derive(Clone)]
struct PivotsHighLow {
    /// Bars required before the pivot.
    left: usize,
    /// Bars required after the pivot.
    right: usize,
    /// The last `left + right + 1` highs.
    highs: ta::Window,
    /// The last `left + right + 1` lows.
    lows: ta::Window,
}

impl Study for PivotsHighLow {
    /// Returns the pivot high and low confirmed by `bar`, or missing.
    fn update(&mut self, bar: &Bar) -> Step {
        self.highs.push(bar.high);
        self.lows.push(bar.low);
        Step::of(vec![
            pivot(&self.highs, self.left, self.right, true),
            pivot(&self.lows, self.left, self.right, false),
        ])
    }

    clone_checkpoint!();
}

/// Creates Pivot Points High Low from `params`; `context` is unused.
fn create_pivots_hl(params: &Params, _context: &Context) -> Box<dyn Study> {
    let (left, right) = (params.len("left"), params.len("right"));
    Box::new(PivotsHighLow {
        left,
        right,
        highs: ta::Window::new(left + right + 1),
        lows: ta::Window::new(left + right + 1),
    })
}

/// Trend Strength Index: Pearson's correlation between the close and the
/// bar number over the window.
#[derive(Clone)]
struct TrendStrength {
    /// The last `len` closes.
    closes: ta::Window,
}

impl Study for TrendStrength {
    /// Returns the correlation in `[-1, 1]` after `bar`, or missing while
    /// the window fills or when the closes do not vary.
    fn update(&mut self, bar: &Bar) -> Step {
        self.closes.push(bar.close);
        if !self.closes.is_full() {
            return Step::of(vec![ta::NA]);
        }
        let n = self.closes.len() as f64;
        let mean_x = (n - 1.0) / 2.0;
        let mean_y = self.closes.iter().sum::<f64>() / n;
        let (mut covariance, mut variance_x, mut variance_y) = (0.0, 0.0, 0.0);
        for (x, y) in self.closes.iter().enumerate() {
            let (dx, dy) = (x as f64 - mean_x, y - mean_y);
            covariance += dx * dy;
            variance_x += dx * dx;
            variance_y += dy * dy;
        }
        Step::of(vec![ta::safe_div(
            covariance,
            (variance_x * variance_y).sqrt(),
        )])
    }

    clone_checkpoint!();
}

/// Creates a Trend Strength Index from `params`; `context` is unused.
fn create_trend_strength(params: &Params, _context: &Context) -> Box<dyn Study> {
    Box::new(TrendStrength {
        closes: ta::Window::new(params.len("length").max(2)),
    })
}

/// Time Weighted Average Price: the mean source value of the exchange day
/// so far, restarting on each day's first bar.
#[derive(Clone)]
struct Twap {
    /// Price source averaged.
    source: PriceSource,
    /// Detects exchange-day changes.
    clock: SessionClock,
    /// Sum of the day's source values.
    sum: f64,
    /// Number of the day's bars.
    count: f64,
}

impl Study for Twap {
    /// Returns the day's running mean including `bar`.
    fn update(&mut self, bar: &Bar) -> Step {
        if self.clock.starts_session(bar.time_ms) {
            self.sum = 0.0;
            self.count = 0.0;
        }
        self.sum += self.source.of(bar);
        self.count += 1.0;
        Step::of(vec![self.sum / self.count])
    }

    clone_checkpoint!();
}

/// Creates a TWAP from `params` and the day boundaries of `context`.
fn create_twap(params: &Params, context: &Context) -> Box<dyn Study> {
    Box::new(Twap {
        source: params.source("source"),
        clock: SessionClock::new(context),
        sum: 0.0,
        count: 0.0,
    })
}

/// Returns a marker plot `id` titled `title` in `color`, drawn `shift`
/// bars to the right (negative to the left).
///
/// The specification shifts confirmed pivots and fractals left by the
/// confirmation input (`-right`, `-n`). [`PlotOffset`] can only follow an
/// input with a positive sign, so the default input's shift is declared;
/// a negated-input offset would track non-default values.
fn marker(id: &'static str, title: &'static str, color: Rgba, shift: i64) -> PlotSpec {
    PlotSpec {
        offset: PlotOffset::Fixed(shift),
        ..styled(line(id, title, color), PlotStyle::Shape)
    }
}

/// Default bars on each side of a pivot.
const PIVOT_BARS: i64 = 10;
/// Default bars on each side of a fractal.
const FRACTAL_BARS: i64 = 2;

/// Returns the built-ins of this module.
pub(super) fn builtins() -> Vec<Builtin> {
    vec![
        Builtin {
            spec: spec(
                "ckstop",
                "Chande Kroll Stop",
                "Chande Kroll Stop",
                Category::Trend,
                Placement::Overlay,
                vec![
                    int("p", "ATR Length", 10, 1, 5000),
                    float("x", "ATR Coefficient", 1.0, 0.01, 100.0, 0.1),
                    int("q", "Stop Length", 9, 1, 5000),
                ],
                vec![
                    line("stop_long", "Stop Long", palette::BLUE),
                    line("stop_short", "Stop Short", palette::ORANGE),
                ],
            ),
            create: create_ckstop,
        },
        Builtin {
            spec: spec(
                "chop_zone",
                "Chop Zone",
                "Chop Zone",
                Category::Trend,
                Placement::Pane,
                Vec::new(),
                vec![styled(
                    line("chop_zone", "Chop Zone", CHOP_COLORS[0]),
                    PlotStyle::Columns,
                )],
            ),
            create: create_chop_zone,
        },
        Builtin {
            spec: spec(
                "fractals",
                "Williams Fractals",
                "Fractals",
                Category::Trend,
                Placement::Overlay,
                vec![int("n", "Periods", FRACTAL_BARS, 2, 100)],
                vec![
                    marker("down", "Down", palette::RED, -FRACTAL_BARS),
                    marker("up", "Up", TEAL, -FRACTAL_BARS),
                ],
            ),
            create: create_fractals,
        },
        Builtin {
            spec: Spec {
                format: Format::Price,
                ..spec(
                    "pivots_hl",
                    "Pivot Points High Low",
                    "Pivots HL",
                    Category::Trend,
                    Placement::Overlay,
                    vec![
                        int("left", "Left Bars", PIVOT_BARS, 1, 500),
                        int("right", "Right Bars", PIVOT_BARS, 1, 500),
                    ],
                    vec![
                        marker("pivot_high", "Pivot High", palette::BLUE, -PIVOT_BARS),
                        marker("pivot_low", "Pivot Low", palette::RED, -PIVOT_BARS),
                    ],
                )
            },
            create: create_pivots_hl,
        },
        Builtin {
            spec: Spec {
                levels: vec![zero_line()],
                ..spec(
                    "trend_strength",
                    "Trend Strength Index",
                    "TSI",
                    Category::Trend,
                    Placement::Pane,
                    vec![length(14)],
                    vec![line("tsi", "Trend Strength Index", palette::BLUE)],
                )
            },
            create: create_trend_strength,
        },
        Builtin {
            spec: spec(
                "twap",
                "Time Weighted Average Price",
                "TWAP",
                Category::Trend,
                Placement::Overlay,
                vec![source("ohlc4")],
                vec![line("twap", "TWAP", palette::BLUE)],
            ),
            create: create_twap,
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::super::DAY_MS;
    use super::super::test_support::{START_MS, flat_bars, hlc_bars, run_in};
    use super::{CHOP_COLORS, chop_color_index, ema_angle};
    use crate::bar::Bar;
    use crate::families::testing::{
        assert_close, assert_incremental_matches_batch, bars_from_closes, run,
    };
    use crate::study::Context;
    use jiff::tz::{TimeZone, offset};

    /// Returns one-minute bars whose highs and lows are the given pairs.
    fn range_bars(highs: &[f64], lows: &[f64]) -> Vec<Bar> {
        let rows: Vec<(f64, f64, f64)> = highs
            .iter()
            .zip(lows)
            .map(|(&high, &low)| (high, low, (high + low) / 2.0))
            .collect();
        hlc_bars(&rows)
    }

    /// Checks the Chande Kroll Stop by hand.
    #[test]
    fn ckstop_offsets_extremes_by_atr() {
        // ATR(1) is the true range 2, 3, 4. Preliminary short stops are
        // high - ATR: 9, 10, 8; long stops low + ATR: 11, 13, 12. The
        // two-bar extremes give long 11, 12 and short 10, 10.
        let bars = hlc_bars(&[(11.0, 9.0, 10.0), (13.0, 10.0, 12.0), (12.0, 8.0, 9.0)]);
        let overrides = [("p", 1.into()), ("x", 1.0.into()), ("q", 2.into())];
        let output = run("ckstop", &overrides, &bars);
        assert_close(&output.plots[0], &[f64::NAN, 11.0, 12.0]);
        assert_close(&output.plots[1], &[f64::NAN, 10.0, 10.0]);
        assert_incremental_matches_batch("ckstop", &overrides, &bars);
        let flat = run("ckstop", &overrides, &flat_bars(&[(4.0, 1.0); 3]));
        assert_close(&flat.plots[0], &[f64::NAN, 4.0, 4.0]);
        // The ATR(10) starts on bar 9; the stop window skips earlier gaps.
        let defaults = run("ckstop", &[], &bars_from_closes(&[1.0; 20]));
        assert!(defaults.plots[0][8].is_nan() && !defaults.plots[0][9].is_nan());
    }

    /// Checks the Chop Zone angle and its color bands.
    #[test]
    fn chop_zone_angle_and_colors() {
        // With a typical price of 1 and a range 1..26 the scale is 1, so
        // the angle is atan of the EMA's rise in degrees, rounded.
        assert_eq!(ema_angle(0.0, 1.0, 1.0, 26.0, 1.0), 45.0);
        assert_eq!(ema_angle(0.05, 0.0, 1.0, 26.0, 1.0), -3.0);
        assert_eq!(ema_angle(0.0, 0.02, 1.0, 26.0, 1.0), 1.0);
        assert!(ema_angle(f64::NAN, 1.0, 1.0, 26.0, 1.0).is_nan());
        let indices: Vec<usize> = [45.0, 4.0, 3.0, 1.0, 0.0, -1.0, -3.0, -4.0, -45.0, f64::NAN]
            .into_iter()
            .map(chop_color_index)
            .collect();
        assert_eq!(indices, [0, 1, 2, 3, 8, 7, 6, 5, 4, 8]);
    }

    /// Checks Chop Zone colors on bars: flat while warming up, then a
    /// steep rise.
    #[test]
    fn chop_zone_colors_bars_by_ema_slope() {
        // 34 closes at 100 seed the EMA at 100; a close of 135 lifts it to
        // 102. The range 99..136 scales the drop of -2/135 to about -0.99,
        // an angle of 45 degrees.
        let mut rows = vec![(101.0, 99.0, 100.0); 34];
        rows.push((136.0, 134.0, 135.0));
        let bars = hlc_bars(&rows);
        let output = run("chop_zone", &[], &bars);
        assert!(output.plots[0].iter().all(|&value| value == 1.0));
        assert!(
            output.colors[0][..34]
                .iter()
                .all(|&color| color == Some(CHOP_COLORS[8]))
        );
        assert_eq!(output.colors[0][34], Some(CHOP_COLORS[0]));
        let flat = run("chop_zone", &[], &bars_from_closes(&[5.0; 40]));
        assert_eq!(flat.colors[0][39], Some(CHOP_COLORS[8]));
        assert_incremental_matches_batch("chop_zone", &[], &bars);
    }

    /// Checks fractal detection, its delay and the strict tie rule.
    #[test]
    fn fractals_mark_strict_extremes() {
        let bars = range_bars(
            &[1.0, 2.0, 5.0, 2.0, 1.0, 1.0],
            &[5.0, 4.0, 0.0, 4.0, 5.0, 5.0],
        );
        let output = run("fractals", &[], &bars);
        let nan = f64::NAN;
        assert_close(&output.plots[0], &[nan, nan, nan, nan, 1.0, nan]);
        assert_close(&output.plots[1], &[nan, nan, nan, nan, 1.0, nan]);
        let tied = range_bars(&[1.0, 2.0, 5.0, 5.0, 1.0, 1.0], &[0.0; 6]);
        let output = run("fractals", &[], &tied);
        assert!(output.plots[1].iter().all(|value| value.is_nan()));
        assert!(output.plots[0].iter().all(|value| value.is_nan()));
        assert_incremental_matches_batch("fractals", &[], &bars);
    }

    /// Checks pivot values, the left-strict and right-inclusive tie rule,
    /// and a flat series.
    #[test]
    fn pivots_hl_reports_confirmed_swing_prices() {
        let overrides = [("left", 1.into()), ("right", 1.into())];
        let bars = range_bars(
            &[1.0, 3.0, 2.0, 4.0, 4.0, 2.0],
            &[0.5, 2.0, 1.0, 3.0, 3.5, 1.5],
        );
        let output = run("pivots_hl", &overrides, &bars);
        let nan = f64::NAN;
        // High 3 at bar 1 is confirmed on bar 2. At bar 3 the tie 4, 4 is
        // a pivot (the newer side may tie) but not at bar 4 (older may not).
        assert_close(&output.plots[0], &[nan, nan, 3.0, nan, 4.0, nan]);
        assert_close(&output.plots[1], &[nan, nan, nan, 1.0, nan, nan]);
        assert_incremental_matches_batch("pivots_hl", &overrides, &bars);
        let flat = run("pivots_hl", &overrides, &flat_bars(&[(1.0, 1.0); 5]));
        assert!(flat.plots[0].iter().all(|value| value.is_nan()));
    }

    /// Checks the Trend Strength Index by hand and on a flat series.
    #[test]
    fn trend_strength_correlates_close_with_time() {
        // Closes 1, 2, 4 against 0, 1, 2: covariance 3, variances 42/9 and
        // 2, so r = 3 / sqrt(84/9).
        let bars = bars_from_closes(&[1.0, 2.0, 4.0]);
        let overrides = [("length", 3.into())];
        let output = run("trend_strength", &overrides, &bars);
        assert_close(
            &output.plots[0],
            &[f64::NAN, f64::NAN, 3.0 / (84.0_f64 / 9.0).sqrt()],
        );
        let falling = run(
            "trend_strength",
            &overrides,
            &bars_from_closes(&[3.0, 2.0, 1.0]),
        );
        assert_close(&falling.plots[0][2..], &[-1.0]);
        let flat = run("trend_strength", &overrides, &bars_from_closes(&[3.0; 3]));
        assert!(flat.plots[0][2].is_nan());
        assert_incremental_matches_batch("trend_strength", &overrides, &bars);
    }

    /// Checks TWAP's running mean and its reset at the exchange midnight.
    #[test]
    fn twap_restarts_each_exchange_day() {
        let hour = 3_600_000;
        // 03:00 and 04:00 UTC fall on Dec 31 in UTC-5; 05:00 is midnight.
        let bars: Vec<Bar> = [(3, 1.0), (4, 3.0), (5, 5.0), (6, 9.0)]
            .into_iter()
            .map(|(h, price)| Bar::new(START_MS + h * hour, price, price, price, price, 1.0))
            .collect();
        let exchange = Context {
            interval_ms: hour,
            time_zone: TimeZone::fixed(offset(-5)),
        };
        let output = run_in("twap", &[], &exchange, &bars);
        assert_close(&output.plots[0], &[1.0, 2.0, 5.0, 7.0]);
        let utc = run("twap", &[], &bars);
        assert_close(&utc.plots[0], &[1.0, 2.0, 3.0, 4.5]);
        let daily = Context {
            interval_ms: DAY_MS,
            ..Context::default()
        };
        let output = run_in("twap", &[], &daily, &bars);
        assert_close(&output.plots[0], &[1.0, 3.0, 5.0, 9.0]);
        assert_incremental_matches_batch("twap", &[], &bars);
        let flat = run("twap", &[], &flat_bars(&[(2.0, 1.0); 3]));
        assert_close(&flat.plots[0], &[2.0; 3]);
    }
}
