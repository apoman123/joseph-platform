// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Renko, Line Break, Kagi and Point & Figure bars for `request.security`
//! with `ticker.renko`, `ticker.linebreak`, `ticker.kagi` and
//! `ticker.pointfigure`, built bar by bar from the symbol's standard bars
//! (Heikin Ashi is built in `security.rs`, one bar for one).
//!
//! Each finished brick, line, segment or column is one bar, stamped with the
//! open time of the standard bar that finished it; one standard bar may
//! finish several (all stamped alike) or none. A bar's volume is the volume
//! traded since the previous one; when a standard bar finishes several, the
//! first holds it and the rest have none.
//!
//! The algorithms, written from the chart types' usual definitions:
//!
//! - **Box size** (`style`): `"Traditional"` is `param` in price;
//!   `"ATR"` is the mean true range of the first `param` standard bars,
//!   fixed from then on (no bars until it is known); `"PercentageLTP"` is
//!   `param` percent of the first close.
//! - **Renko**: bricks sit on multiples of the box size from the first
//!   price. A brick up forms when price reaches the top of the last brick
//!   plus one box, a brick down when it reaches its bottom minus one box (so
//!   a reversal takes two boxes from the last close). With `source = "OHLC"`
//!   each standard bar is walked open, low, high, close (open, high, low,
//!   close for a falling bar); with `"Close"` only its close counts. With
//!   `request_wicks`, a brick's high and low reach the extremes price made
//!   since the previous brick; otherwise they are its open and close.
//! - **Line Break**: on closes. A rising line continues when the close
//!   passes the last line's close, and reverses when it breaks the low of
//!   the last `number_of_lines` lines (falling lines the other way).
//! - **Kagi**: on closes. A segment runs while price extends it and ends
//!   when price reverses from its extreme by the reversal amount; the
//!   ended segment (start to extreme) is a bar.
//! - **Point & Figure**: with `source = "hl"` on highs and lows (a column
//!   extends first, then checks for a reversal), with `"close"` on closes.
//!   An X column ends when price falls `reversal` boxes below its top, an O
//!   column when it rises `reversal` boxes above its bottom; the ended
//!   column (bottom to top for X, top to bottom for O) is a bar.
//!
//! Known differences from TradingView: TradingView sizes `"ATR"` and
//! `"PercentageLTP"` boxes from its most recent data and redraws history
//! when they change, while these stay fixed from the start so history never
//! changes; Kagi, Point & Figure and Line Break here show only finished
//! segments, columns and lines (TradingView's last one may still be
//! forming), and Renko shows only finished bricks; TradingView's exact
//! anchoring of the first brick and box is not documented.

use crate::bar::Bar;
use crate::host::{BoxStyle, ChartBars};

/// Prices nearer than this to a box edge count as on it.
const EPS: f64 = 1e-9;

/// Builds non-standard bars from standard ones.
#[derive(Clone, Debug)]
pub(crate) struct Builder {
    /// What it builds.
    kind: Kind,
    /// The box size or reversal amount.
    size: Sizer,
    /// Volume since the last bar it gave.
    volume: f64,
}

/// The per-type state.
#[derive(Clone, Debug)]
enum Kind {
    /// Renko: the last brick's open and close (or the anchor twice), the
    /// extremes since, and the settings.
    Renko {
        /// The last brick's open and close.
        last: Option<(f64, f64)>,
        /// The highest and lowest price since the last brick.
        range: (f64, f64),
        /// Keep wicks.
        wicks: bool,
        /// Walk open, high, low and close rather than closes only.
        ohlc: bool,
    },
    /// Line Break: the recent lines' opens and closes.
    LineBreak {
        /// The newest lines, oldest first.
        lines: Vec<(f64, f64)>,
        /// How many lines a reversal breaks.
        n: usize,
    },
    /// Kagi: the segment's start, its extreme and direction.
    Kagi {
        /// Start, extreme and direction (1 up, -1 down, 0 not yet known).
        seg: Option<(f64, f64, i8)>,
    },
    /// Point & Figure: the column's bottom, top and direction.
    Pnf {
        /// Bottom, top and direction (1 X, -1 O, 0 not yet known).
        col: Option<(f64, f64, i8)>,
        /// Use highs and lows rather than closes.
        hl: bool,
        /// Boxes a reversal takes.
        reversal: f64,
    },
}

/// The box size: fixed, or learned from the first bars.
#[derive(Clone, Debug)]
struct Sizer {
    /// How it is chosen.
    style: BoxStyle,
    /// The style's parameter.
    param: f64,
    /// The size once known.
    size: Option<f64>,
    /// ATR: the previous close, the true ranges summed and their count.
    atr: (f64, f64, usize),
}

impl Sizer {
    /// Learns from bar `b` and returns the size once known.
    fn update(&mut self, b: &Bar) -> Option<f64> {
        if self.size.is_some() {
            return self.size;
        }
        match self.style {
            BoxStyle::Traditional => self.size = Some(self.param),
            BoxStyle::PercentageLtp => self.size = Some(b.close * self.param / 100.0),
            BoxStyle::Atr => {
                let (prev, sum, n) = self.atr;
                let tr = if n == 0 {
                    b.high - b.low
                } else {
                    (b.high - b.low)
                        .max((b.high - prev).abs())
                        .max((b.low - prev).abs())
                };
                self.atr = (b.close, sum + tr, n + 1);
                let len = (self.param.round() as usize).max(1);
                if n + 1 >= len {
                    self.size = Some((sum + tr) / len as f64);
                }
            }
        }
        self.size = self.size.filter(|s| s.is_finite() && *s > 0.0);
        self.size
    }
}

impl Builder {
    /// Returns a builder of `chart` bars, or `None` for Heikin Ashi (built
    /// elsewhere).
    pub fn new(chart: &ChartBars) -> Option<Builder> {
        let sizer = |style: BoxStyle, param: f64| Sizer {
            style,
            param,
            size: None,
            atr: (f64::NAN, 0.0, 0),
        };
        let (kind, size) = match chart {
            ChartBars::Heikinashi => return None,
            ChartBars::Renko {
                style,
                param,
                wicks,
                source,
            } => (
                Kind::Renko {
                    last: None,
                    range: (f64::NEG_INFINITY, f64::INFINITY),
                    wicks: *wicks,
                    ohlc: source.eq_ignore_ascii_case("ohlc"),
                },
                sizer(*style, *param),
            ),
            ChartBars::Linebreak { lines } => (
                Kind::LineBreak {
                    lines: Vec::new(),
                    n: (*lines).max(1) as usize,
                },
                sizer(BoxStyle::Traditional, 1.0),
            ),
            ChartBars::Kagi { style, param } => (Kind::Kagi { seg: None }, sizer(*style, *param)),
            ChartBars::Pointfigure {
                source,
                style,
                param,
                reversal,
            } => (
                Kind::Pnf {
                    col: None,
                    hl: source.eq_ignore_ascii_case("hl"),
                    reversal: f64::from((*reversal).max(1)),
                },
                sizer(*style, *param),
            ),
        };
        Some(Builder {
            kind,
            size,
            volume: 0.0,
        })
    }

    /// Takes in the finished standard bar `b` and appends the bars it
    /// finishes to `out`.
    pub fn push(&mut self, b: &Bar, out: &mut Vec<Bar>) {
        let first = out.len();
        self.volume += if b.volume.is_finite() { b.volume } else { 0.0 };
        if [b.open, b.high, b.low, b.close]
            .iter()
            .any(|x| !x.is_finite())
        {
            return;
        }
        let size = self.size.update(b);
        let mut emit = |open: f64, close: f64, high: f64, low: f64| {
            out.push(Bar {
                time: b.time,
                open,
                high: high.max(open).max(close),
                low: low.min(open).min(close),
                close,
                volume: 0.0,
            });
        };
        match &mut self.kind {
            Kind::Renko {
                last,
                range,
                wicks,
                ohlc,
            } => {
                let Some(size) = size else { return };
                let path: &[f64] = if !*ohlc {
                    &[b.close]
                } else if b.close >= b.open {
                    &[b.open, b.low, b.high, b.close]
                } else {
                    &[b.open, b.high, b.low, b.close]
                };
                for &p in path {
                    let (o, c) = *last.get_or_insert_with(|| {
                        let anchor = (p / size + EPS).floor() * size;
                        (anchor, anchor)
                    });
                    *range = (range.0.max(p), range.1.min(p));
                    let (mut top, mut bottom) = (o.max(c), o.min(c));
                    while p >= top + size - EPS * size {
                        let low = if *wicks { range.1 } else { top };
                        emit(top, top + size, top + size, low);
                        *last = Some((top, top + size));
                        (bottom, top) = (top, top + size);
                        *range = (top, top);
                    }
                    while p <= bottom - size + EPS * size {
                        let high = if *wicks { range.0 } else { bottom };
                        emit(bottom, bottom - size, high, bottom - size);
                        *last = Some((bottom, bottom - size));
                        bottom -= size;
                        *range = (bottom, bottom);
                    }
                }
            }
            Kind::LineBreak { lines, n } => {
                let c = b.close;
                let Some(&(lo, lc)) = lines.last() else {
                    if c != b.open {
                        emit(b.open, c, b.open.max(c), b.open.min(c));
                        lines.push((b.open, c));
                    }
                    self.finish(out, first);
                    return;
                };
                let recent = &lines[lines.len().saturating_sub(*n)..];
                let high = recent
                    .iter()
                    .map(|(o, c)| o.max(*c))
                    .fold(f64::MIN, f64::max);
                let low = recent
                    .iter()
                    .map(|(o, c)| o.min(*c))
                    .fold(f64::MAX, f64::min);
                let up = lc > lo;
                let line = if up {
                    if c > lc {
                        Some((lc, c))
                    } else if c < low {
                        Some((lo, c))
                    } else {
                        None
                    }
                } else if c < lc {
                    Some((lc, c))
                } else if c > high {
                    Some((lo, c))
                } else {
                    None
                };
                if let Some((o, c)) = line {
                    emit(o, c, o.max(c), o.min(c));
                    lines.push((o, c));
                    if lines.len() > *n + 1 {
                        lines.remove(0);
                    }
                }
            }
            Kind::Kagi { seg } => {
                let Some(r) = size else { return };
                let p = b.close;
                let (start, ext, dir) = seg.get_or_insert((p, p, 0));
                match *dir {
                    0 => {
                        if p >= *start + r {
                            (*ext, *dir) = (p, 1);
                        } else if p <= *start - r {
                            (*ext, *dir) = (p, -1);
                        }
                    }
                    1 if p > *ext => *ext = p,
                    -1 if p < *ext => *ext = p,
                    d if (*ext - p) * f64::from(d) >= r - EPS * r => {
                        emit(*start, *ext, start.max(*ext), start.min(*ext));
                        (*start, *ext, *dir) = (*ext, p, -d);
                    }
                    _ => {}
                }
            }
            Kind::Pnf { col, hl, reversal } => {
                let Some(bx) = size else { return };
                let (h, l) = if *hl {
                    (b.high, b.low)
                } else {
                    (b.close, b.close)
                };
                let down = |x: f64| (x / bx + EPS).floor() * bx;
                let up = |x: f64| (x / bx - EPS).ceil() * bx;
                let (bottom, top, dir) = col.get_or_insert_with(|| {
                    let base = down(b.close);
                    (base, base, 0)
                });
                match *dir {
                    0 => {
                        if h >= *top + bx - EPS * bx {
                            (*top, *dir) = (down(h), 1);
                        } else if l <= *bottom - bx + EPS * bx {
                            (*bottom, *dir) = (up(l), -1);
                        }
                    }
                    1 => {
                        if h >= *top + bx - EPS * bx {
                            *top = down(h);
                        } else if l <= *top - *reversal * bx + EPS * bx {
                            emit(*bottom, *top, *top, *bottom);
                            (*top, *bottom, *dir) = (*top - bx, up(l), -1);
                        }
                    }
                    _ => {
                        if l <= *bottom - bx + EPS * bx {
                            *bottom = up(l);
                        } else if h >= *bottom + *reversal * bx - EPS * bx {
                            emit(*top, *bottom, *top, *bottom);
                            (*bottom, *top, *dir) = (*bottom + bx, down(h), 1);
                        }
                    }
                }
            }
        }
        self.finish(out, first);
    }

    /// Gives the volume since the last bar to the first bar appended after
    /// `first`.
    fn finish(&mut self, out: &mut [Bar], first: usize) {
        if let Some(b) = out.get_mut(first) {
            b.volume = std::mem::take(&mut self.volume);
        }
    }
}

/// Tests the bar builders on hand-worked series.
#[cfg(test)]
mod tests {
    use super::*;

    /// Returns bars closing at `closes` (open at the previous close).
    fn bars(closes: &[f64]) -> Vec<Bar> {
        let mut prev = closes[0];
        closes
            .iter()
            .enumerate()
            .map(|(i, &c)| {
                let b = Bar::new(i as i64, prev, prev.max(c), prev.min(c), c, 1.0);
                prev = c;
                b
            })
            .collect()
    }

    /// Returns the (open, close) of every bar `chart` builds from `closes`.
    fn build(chart: ChartBars, closes: &[f64]) -> Vec<(f64, f64)> {
        let mut b = Builder::new(&chart).expect("a builder");
        let mut out = Vec::new();
        for bar in bars(closes) {
            b.push(&bar, &mut out);
        }
        out.iter().map(|b| (b.open, b.close)).collect()
    }

    /// Checks Renko bricks: one box up per box of rise, two to reverse.
    #[test]
    fn renko_bricks() {
        let chart = ChartBars::Renko {
            style: BoxStyle::Traditional,
            param: 1.0,
            wicks: false,
            source: "Close".into(),
        };
        assert_eq!(
            build(chart, &[10.0, 11.0, 13.5, 12.5, 11.0, 10.9]),
            [(10.0, 11.0), (11.0, 12.0), (12.0, 13.0), (12.0, 11.0),]
        );
    }

    /// Checks a three-line break: continuation past the last close, reversal
    /// only past three lines.
    #[test]
    fn line_break() {
        let chart = ChartBars::Linebreak { lines: 3 };
        assert_eq!(
            build(chart, &[10.0, 11.0, 12.0, 13.0, 11.5, 9.5, 9.0]),
            [
                (10.0, 11.0),
                (11.0, 12.0),
                (12.0, 13.0),
                (12.0, 9.5),
                (9.5, 9.0)
            ]
        );
    }

    /// Checks Kagi segments end on a reversal of the reversal amount.
    #[test]
    fn kagi_segments() {
        let chart = ChartBars::Kagi {
            style: BoxStyle::Traditional,
            param: 2.0,
        };
        assert_eq!(
            build(chart, &[10.0, 13.0, 15.0, 14.0, 12.5, 11.0, 14.0]),
            [(10.0, 15.0), (15.0, 11.0)]
        );
    }

    /// Checks Point & Figure columns on closes with a three-box reversal.
    #[test]
    fn point_and_figure_columns() {
        let chart = ChartBars::Pointfigure {
            source: "close".into(),
            style: BoxStyle::Traditional,
            param: 1.0,
            reversal: 3,
        };
        assert_eq!(
            build(chart, &[10.0, 12.0, 14.0, 12.0, 11.0, 13.0, 15.0]),
            [(10.0, 14.0), (13.0, 11.0)]
        );
    }

    /// Checks that ATR boxes wait for their length of bars.
    #[test]
    fn atr_boxes_wait() {
        let chart = ChartBars::Renko {
            style: BoxStyle::Atr,
            param: 3.0,
            wicks: false,
            source: "Close".into(),
        };
        // Ranges of 0, 2, 2: an ATR of 4/3 after three bars.
        let got = build(chart, &[10.0, 12.0, 14.0, 20.0]);
        assert!(!got.is_empty());
        assert!(
            got.iter()
                .all(|(o, c)| ((c - o).abs() - 4.0 / 3.0).abs() < 1e-9)
        );
    }
}
