// SPDX-License-Identifier: AGPL-3.0-only
//! Volume studies: Chaikin Oscillator, Klinger Oscillator, Net Volume and
//! 24-hour Volume.
//!
//! Specification: OpenTern v0.3.15 crates/series/src/builtins/wave2.rs (MIT).
//! Implementation written from the published definitions.

use super::{DAY_MS, LEAF, hex, spec, styled, zero_line};
use crate::bar::Bar;
use crate::spec::{Category, Format, Placement, PlotStyle, Spec, int, line, palette};
use crate::study::{Builtin, Context, Step, Study};
use crate::{Params, clone_checkpoint, ta};
use std::collections::VecDeque;

/// Chaikin Oscillator: the fast minus the slow EMA of the
/// accumulation/distribution line.
#[derive(Clone)]
struct ChaikinOscillator {
    /// Running accumulation/distribution total; missing flows count as zero.
    accumulation: f64,
    /// Fast average of the line.
    fast: ta::Smooth,
    /// Slow average of the line.
    slow: ta::Smooth,
}

/// Returns Chaikin's money-flow volume of `bar`: the close location value
/// `((close - low) - (high - close)) / (high - low)` times volume, or zero
/// when the bar has no range.
fn money_flow_volume(bar: &Bar) -> f64 {
    if bar.high == bar.low {
        0.0
    } else {
        (2.0 * bar.close - bar.low - bar.high) / (bar.high - bar.low) * bar.volume
    }
}

impl Study for ChaikinOscillator {
    /// Returns the oscillator after adding the money flow of `bar`.
    fn update(&mut self, bar: &Bar) -> Step {
        self.accumulation += ta::nz(money_flow_volume(bar), 0.0);
        let fast = self.fast.update(self.accumulation);
        let slow = self.slow.update(self.accumulation);
        Step::of(vec![fast - slow])
    }

    clone_checkpoint!();
}

/// Creates a Chaikin Oscillator from `params`; `context` is unused.
fn create_chaikin_osc(params: &Params, _context: &Context) -> Box<dyn Study> {
    Box::new(ChaikinOscillator {
        accumulation: 0.0,
        fast: ta::Smooth::ema(params.len("short")),
        slow: ta::Smooth::ema(params.len("long")),
    })
}

/// Klinger Oscillator in the charting-platform form: volume signed by the
/// direction of the typical price, fast minus slow EMA, and a signal EMA.
///
/// Klinger's original volume force also scales by the trend's cumulative
/// range; the platform form, which the specification follows, does not.
#[derive(Clone)]
struct Klinger {
    /// Previous typical price, or missing on the first bar.
    previous: f64,
    /// Fast average of signed volume.
    fast: ta::Smooth,
    /// Slow average of signed volume.
    slow: ta::Smooth,
    /// Signal average of the oscillator.
    signal: ta::Smooth,
}

impl Study for Klinger {
    /// Returns the oscillator and its signal after `bar`.
    fn update(&mut self, bar: &Bar) -> Step {
        let typical = (bar.high + bar.low + bar.close) / 3.0;
        // A missing change (the first bar) is not `>= 0`, so it signs negative.
        let signed = if typical - self.previous >= 0.0 {
            bar.volume
        } else {
            -bar.volume
        };
        self.previous = typical;
        let oscillator = self.fast.update(signed) - self.slow.update(signed);
        Step::of(vec![oscillator, self.signal.update(oscillator)])
    }

    clone_checkpoint!();
}

/// Creates a Klinger Oscillator from `params`; `context` is unused.
fn create_kvo(params: &Params, _context: &Context) -> Box<dyn Study> {
    Box::new(Klinger {
        previous: ta::NA,
        fast: ta::Smooth::ema(params.len("fast")),
        slow: ta::Smooth::ema(params.len("slow")),
        signal: ta::Smooth::ema(params.len("signal")),
    })
}

/// Net Volume: the bar's volume signed by the direction of its close.
#[derive(Clone)]
struct NetVolume {
    /// Previous close, or missing on the first bar.
    previous: f64,
}

impl Study for NetVolume {
    /// Returns plus or minus the volume of `bar`, or zero when the close did
    /// not change or has no predecessor.
    fn update(&mut self, bar: &Bar) -> Step {
        let change = bar.close - self.previous;
        self.previous = bar.close;
        let value = if change > 0.0 {
            bar.volume
        } else if change < 0.0 {
            -bar.volume
        } else {
            0.0
        };
        Step::of(vec![value])
    }

    clone_checkpoint!();
}

/// Creates a Net Volume study; `params` and `context` are unused.
fn create_net_volume(_params: &Params, _context: &Context) -> Box<dyn Study> {
    Box::new(NetVolume { previous: ta::NA })
}

/// 24-hour Volume: total volume of the bars that started within the last
/// 24 hours, including the current bar.
#[derive(Clone)]
struct RollingDayVolume {
    /// Start time and volume of each bar in the window, oldest first.
    window: VecDeque<(i64, f64)>,
    /// Sum of the window's present volumes.
    sum: f64,
    /// Number of bars in the window whose volume is missing.
    missing: usize,
}

impl Study for RollingDayVolume {
    /// Returns the window total after adding `bar`, or missing while a bar
    /// in the window has no volume.
    fn update(&mut self, bar: &Bar) -> Step {
        self.window.push_back((bar.time_ms, bar.volume));
        if bar.volume.is_nan() {
            self.missing += 1;
        } else {
            self.sum += bar.volume;
        }
        while let Some(&(start, volume)) = self.window.front() {
            if bar.time_ms - start < DAY_MS {
                break;
            }
            self.window.pop_front();
            if volume.is_nan() {
                self.missing -= 1;
            } else {
                self.sum -= volume;
            }
        }
        Step::of(vec![if self.missing > 0 { ta::NA } else { self.sum }])
    }

    clone_checkpoint!();
}

/// Creates a 24-hour Volume study; `params` and `context` are unused.
fn create_volume_24h(_params: &Params, _context: &Context) -> Box<dyn Study> {
    Box::new(RollingDayVolume {
        window: VecDeque::new(),
        sum: 0.0,
        missing: 0,
    })
}

/// Returns `spec` with a zero line.
fn with_zero_line(spec: Spec) -> Spec {
    Spec {
        levels: vec![zero_line()],
        ..spec
    }
}

/// Returns the built-ins of this module.
pub(super) fn builtins() -> Vec<Builtin> {
    vec![
        Builtin {
            spec: with_zero_line(spec(
                "chaikin_osc",
                "Chaikin Oscillator",
                "Chaikin Osc",
                Category::Volume,
                Placement::Pane,
                vec![
                    int("short", "Fast Length", 3, 1, 5000),
                    int("long", "Slow Length", 10, 1, 5000),
                ],
                vec![line("osc", "Chaikin Oscillator", hex(0xec407a))],
            )),
            create: create_chaikin_osc,
        },
        Builtin {
            spec: with_zero_line(spec(
                "kvo",
                "Klinger Oscillator",
                "KVO",
                Category::Volume,
                Placement::Pane,
                vec![
                    int("fast", "Fast Length", 34, 1, 5000),
                    int("slow", "Slow Length", 55, 1, 5000),
                    int("signal", "Signal Length", 13, 1, 5000),
                ],
                vec![
                    line("kvo", "Klinger Oscillator", palette::BLUE),
                    line("signal", "Signal", LEAF),
                ],
            )),
            create: create_kvo,
        },
        Builtin {
            spec: with_zero_line(spec(
                "net_volume",
                "Net Volume",
                "Net Volume",
                Category::Volume,
                Placement::Pane,
                Vec::new(),
                vec![line("net_volume", "Net Volume", palette::BLUE)],
            )),
            create: create_net_volume,
        },
        Builtin {
            spec: Spec {
                format: Format::Volume,
                ..spec(
                    "volume_24h",
                    "24-hour Volume",
                    "24h Vol",
                    Category::Volume,
                    Placement::Pane,
                    Vec::new(),
                    vec![styled(
                        line("volume", "24h Volume", palette::BLUE),
                        PlotStyle::Columns,
                    )],
                )
            },
            create: create_volume_24h,
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::super::test_support::{START_MS, flat_bars, hlc_bars};
    use crate::bar::Bar;
    use crate::families::testing::{assert_close, assert_incremental_matches_batch, run};

    /// Checks the Chaikin Oscillator against a hand-computed A/D line.
    #[test]
    fn chaikin_osc_differences_ema_of_accumulation() {
        // Money flow: close at high (+1 x 100), at low (-1 x 50), and at
        // the 3/4 point of a 4-point range (+0.5 x 40): A/D 100, 50, 70.
        // EMA(1) is the line; EMA(2) seeds at 75, then 2/3*70 + 1/3*75.
        let mut bars = hlc_bars(&[(10.0, 8.0, 10.0), (10.0, 8.0, 8.0), (12.0, 8.0, 11.0)]);
        for (bar, volume) in bars.iter_mut().zip([100.0, 50.0, 40.0]) {
            bar.volume = volume;
        }
        let overrides = [("short", 1.into()), ("long", 2.into())];
        let output = run("chaikin_osc", &overrides, &bars);
        assert_close(&output.plots[0], &[f64::NAN, -25.0, 70.0 - 215.0 / 3.0]);
        assert_incremental_matches_batch("chaikin_osc", &overrides, &bars);
        // Zero range and zero volume carry no money flow.
        let flat = run("chaikin_osc", &overrides, &flat_bars(&[(5.0, 10.0); 4]));
        assert_close(&flat.plots[0], &[f64::NAN, 0.0, 0.0, 0.0]);
        let defaults = run("chaikin_osc", &[], &hlc_bars(&[(2.0, 1.0, 1.5); 12]));
        assert!(defaults.plots[0][8].is_nan() && !defaults.plots[0][9].is_nan());
    }

    /// Checks the Klinger Oscillator's signed volume and averages.
    #[test]
    fn kvo_signs_volume_by_typical_price() {
        // Signed volume -10 (first bar), +20, -30. EMA(1) is the input;
        // EMA(2) seeds at 5, then 2/3*-30 + 1/3*5 = -55/3.
        let bars = flat_bars(&[(1.0, 10.0), (2.0, 20.0), (1.0, 30.0)]);
        let overrides = [("fast", 1.into()), ("slow", 2.into()), ("signal", 1.into())];
        let output = run("kvo", &overrides, &bars);
        let expected = [f64::NAN, 15.0, -30.0 + 55.0 / 3.0];
        assert_close(&output.plots[0], &expected);
        assert_close(&output.plots[1], &expected);
        assert_incremental_matches_batch("kvo", &overrides, &bars);
        // An unchanged price counts as rising; zero volume gives zero.
        let flat = run("kvo", &overrides, &flat_bars(&[(1.0, 0.0); 3]));
        assert_close(&flat.plots[0], &[f64::NAN, 0.0, 0.0]);
        // The slow EMA seeds on bar 55 and the signal 12 bars later.
        let defaults = run("kvo", &[], &flat_bars(&[(1.0, 1.0); 70]));
        assert!(defaults.plots[0][53].is_nan() && !defaults.plots[0][54].is_nan());
        assert!(defaults.plots[1][65].is_nan() && !defaults.plots[1][66].is_nan());
    }

    /// Checks Net Volume's sign, first bar and unchanged closes.
    #[test]
    fn net_volume_signs_by_close_change() {
        let bars = flat_bars(&[(1.0, 10.0), (2.0, 20.0), (2.0, 30.0), (1.0, 40.0)]);
        let output = run("net_volume", &[], &bars);
        assert_close(&output.plots[0], &[0.0, 20.0, 0.0, -40.0]);
        let mut gap = bars.clone();
        gap[1].volume = f64::NAN;
        assert!(run("net_volume", &[], &gap).plots[0][1].is_nan());
        assert_incremental_matches_batch("net_volume", &[], &bars);
    }

    /// Checks the 24-hour window, a missing volume and recovery after it.
    #[test]
    fn volume_24h_sums_the_trailing_day() {
        let half_day = 43_200_000;
        let volumes = [1.0, 2.0, 4.0, f64::NAN, 8.0, 16.0, 0.0, 0.0];
        let bars: Vec<Bar> = volumes
            .iter()
            .enumerate()
            .map(|(index, &volume)| {
                Bar::new(
                    START_MS + index as i64 * half_day,
                    1.0,
                    1.0,
                    1.0,
                    1.0,
                    volume,
                )
            })
            .collect();
        let output = run("volume_24h", &[], &bars);
        // Each bar sees itself and the bar twelve hours earlier.
        assert_close(
            &output.plots[0],
            &[1.0, 3.0, 6.0, f64::NAN, f64::NAN, 24.0, 16.0, 0.0],
        );
        assert_incremental_matches_batch("volume_24h", &[], &bars);
    }
}
