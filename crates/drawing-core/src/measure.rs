// SPDX-License-Identifier: AGPL-3.0-only
//! Exact data-space math of the tools: Fibonacci levels, position sizing,
//! ranges and pattern ratios.
//!
//! Everything here works on anchors (times and exact decimal prices), so the
//! numbers a tool shows do not depend on zoom. Pixel geometry lives in
//! [`crate::geometry`].
//!
//! # Rounding
//!
//! Prices derived from anchors (levels, targets) are exact; they round only
//! to a tick when the caller passes one (half away from zero, as
//! [`crate::transform::round_to_tick`]). Percentages and ratios are rounded
//! to 2 (percent) or 3 (pattern ratios) decimal places, half away from zero.
//! Position quantities round down, see [`crate::style::Sizing`].

use rust_decimal::{Decimal, RoundingStrategy};

use crate::anchor::Anchor;
use crate::style::{Level, Sizing};
use crate::transform::{TimeAxis, round_to_tick};

/// Rounds `value` to `dp` decimal places, half away from zero.
fn round(value: Decimal, dp: u32) -> Decimal {
    value.round_dp_with_strategy(dp, RoundingStrategy::MidpointAwayFromZero)
}

/// Rounds `price` to `tick` when one is given.
fn tick_round(price: Decimal, tick: Option<Decimal>) -> Decimal {
    tick.map_or(price, |tick| round_to_tick(price, tick))
}

/// A level and the price it sits at.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LevelPrice {
    /// The level.
    pub level: Level,
    /// Its price.
    pub price: Decimal,
}

/// Returns the retracement prices of `levels` between `start` and `end`:
/// level 1 at the start, 0 at the end, `price = end + (start - end) * r`.
pub fn fib_retracement(
    start: &Anchor,
    end: &Anchor,
    levels: &[Level],
    tick: Option<Decimal>,
) -> Vec<LevelPrice> {
    let span = start.price - end.price;
    levels
        .iter()
        .filter_map(|level| {
            let price = end.price.checked_add(span.checked_mul(level.value)?)?;
            Some(LevelPrice {
                level: level.clone(),
                price: tick_round(price, tick),
            })
        })
        .collect()
}

/// Returns the trend-based extension prices of `levels` from `a`, `b`, `c`:
/// `price = C + (B - A) * r`.
pub fn fib_extension(
    a: &Anchor,
    b: &Anchor,
    c: &Anchor,
    levels: &[Level],
    tick: Option<Decimal>,
) -> Vec<LevelPrice> {
    let span = b.price - a.price;
    levels
        .iter()
        .filter_map(|level| {
            let price = c.price.checked_add(span.checked_mul(level.value)?)?;
            Some(LevelPrice {
                level: level.clone(),
                price: tick_round(price, tick),
            })
        })
        .collect()
}

/// Returns the times of the Fibonacci time zones of `levels` from `a` to
/// `b`: zone `F` at bar index `index(a) + F * (index(b) - index(a))` on
/// `axis` (so gaps between sessions take no room), rounded to the nearest
/// bar slot. When `a` and `b` are less than half a bar apart only zone 0 is
/// returned.
pub fn fib_time_zones(a: &Anchor, b: &Anchor, levels: &[Level], axis: &TimeAxis) -> Vec<i64> {
    let (ia, ib) = (axis.index(a.time_ms), axis.index(b.time_ms));
    let step = ib - ia;
    levels
        .iter()
        .filter(|level| level.visible)
        .filter(|level| step.abs() >= 0.5 || level.value.is_zero())
        .map(|level| axis.bar_time(ia + step * crate::drawing::f64_of(level.value)))
        .collect()
}

/// Which way a position trades.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Side {
    /// Profits when price rises.
    Long,
    /// Profits when price falls.
    Short,
}

/// What a position drawing shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PositionMetrics {
    /// Reward per unit (target distance in the profitable direction).
    pub reward: Decimal,
    /// Risk per unit (stop distance in the losing direction).
    pub risk: Decimal,
    /// Reward over risk, 2 decimals; `None` when the risk is zero.
    pub risk_reward: Option<Decimal>,
    /// Target distance in percent of entry, 2 decimals (0 for a zero entry).
    pub target_percent: Decimal,
    /// Stop distance in percent of entry, 2 decimals (0 for a zero entry).
    pub stop_percent: Decimal,
    /// Whether target and stop sit on the correct sides of entry.
    pub valid: bool,
    /// The quantity [`Sizing`] gives, rounded down; `None` when the risk
    /// per unit or the risk amount is not positive.
    pub quantity: Option<Decimal>,
    /// The amount at risk with that quantity.
    pub amount_at_risk: Option<Decimal>,
    /// The amount gained at the target with that quantity.
    pub amount_at_target: Option<Decimal>,
}

/// Returns the metrics of a `side` position with `entry`, `target` and
/// `stop` prices sized by `sizing` (see [`Sizing`] for the rounding).
pub fn position(
    side: Side,
    entry: Decimal,
    target: Decimal,
    stop: Decimal,
    sizing: &Sizing,
) -> PositionMetrics {
    let (reward, risk) = match side {
        Side::Long => (target - entry, entry - stop),
        Side::Short => (entry - target, stop - entry),
    };
    let percent = |value: Decimal| {
        if entry.is_zero() {
            Decimal::ZERO
        } else {
            round(value / entry * Decimal::ONE_HUNDRED, 2)
        }
    };
    let quantity = quantity(sizing, (entry - stop).abs());
    PositionMetrics {
        reward,
        risk,
        risk_reward: (!risk.is_zero()).then(|| round(reward / risk, 2)),
        target_percent: percent(reward),
        stop_percent: percent(risk),
        valid: reward >= Decimal::ZERO && risk > Decimal::ZERO,
        quantity,
        amount_at_risk: quantity.map(|q| q * (entry - stop).abs()),
        amount_at_target: quantity.map(|q| q * (target - entry).abs()),
    }
}

/// Returns the quantity risking `sizing`'s amount over `per_unit` (the
/// entry-to-stop distance): rounded down to whole lots, or truncated to 8
/// decimals without a lot. `None` when either is not positive.
pub fn quantity(sizing: &Sizing, per_unit: Decimal) -> Option<Decimal> {
    let amount = if sizing.risk_is_percent {
        sizing.account.checked_mul(sizing.risk)? / Decimal::ONE_HUNDRED
    } else {
        sizing.risk
    };
    if per_unit <= Decimal::ZERO || amount <= Decimal::ZERO {
        return None;
    }
    let raw = amount.checked_div(per_unit)?;
    Some(
        if sizing.lot > Decimal::ZERO {
            (raw / sizing.lot).floor() * sizing.lot
        } else {
            raw.round_dp_with_strategy(8, RoundingStrategy::ToZero)
        }
        .normalize(),
    )
}

/// What a price, date or date-and-price range shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RangeStats {
    /// End price minus start price.
    pub price_change: Decimal,
    /// The change in percent of the start price, 2 decimals (0 for a zero
    /// start).
    pub percent_change: Decimal,
    /// The change in ticks, when a tick is given (rounded half away).
    pub ticks: Option<Decimal>,
    /// Bars from start to end (negative when drawn backwards), rounded to
    /// the nearest whole bar.
    pub bars: i64,
    /// End time minus start time, in milliseconds.
    pub duration_ms: i64,
}

/// Returns the range from `start` to `end` measured on `axis`.
pub fn range(start: &Anchor, end: &Anchor, axis: &TimeAxis, tick: Option<Decimal>) -> RangeStats {
    let change = end.price - start.price;
    RangeStats {
        price_change: change,
        percent_change: if start.price.is_zero() {
            Decimal::ZERO
        } else {
            round(change / start.price * Decimal::ONE_HUNDRED, 2)
        },
        ticks: tick
            .filter(|tick| *tick > Decimal::ZERO)
            .map(|tick| round(change / tick, 0)),
        bars: (axis.index(end.time_ms) - axis.index(start.time_ms)).round() as i64,
        duration_ms: end.time_ms - start.time_ms,
    }
}

/// Returns the price at `time_ms` on the line through `a` and `b` (exact;
/// `a`'s price for a vertical line).
pub fn line_price_at(a: &Anchor, b: &Anchor, time_ms: i64) -> Decimal {
    if a.time_ms == b.time_ms {
        return a.price;
    }
    let slope = (b.price - a.price) / Decimal::from(b.time_ms - a.time_ms);
    a.price + slope * Decimal::from(time_ms - a.time_ms)
}

/// The neckline and measured target of a head and shoulders.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeadShouldersLevels {
    /// The neckline price at the head's time.
    pub neck_at_head: Decimal,
    /// The neckline price at the last point's time.
    pub neck_at_end: Decimal,
    /// The target: the head's distance from the neckline, from the neckline
    /// at the last point, the other way.
    pub target: Decimal,
}

/// Returns the neckline (through points 2 and 4) and target of the seven
/// points of a head and shoulders, or `None` with fewer points.
pub fn head_shoulders(points: &[Anchor]) -> Option<HeadShouldersLevels> {
    let [_, _, neck1, head, neck2, _, end] = points else {
        return None;
    };
    let neck_at_head = line_price_at(neck1, neck2, head.time_ms);
    let neck_at_end = line_price_at(neck1, neck2, end.time_ms);
    Some(HeadShouldersLevels {
        neck_at_head,
        neck_at_end,
        target: neck_at_end - (head.price - neck_at_head),
    })
}

/// The ratios of an ABCD pattern.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AbcdRatios {
    /// |C − B| / |B − A|, 3 decimals; `None` when AB is flat.
    pub bc_ab: Option<Decimal>,
    /// |D − C| / |C − B|, 3 decimals; `None` when BC is flat.
    pub cd_bc: Option<Decimal>,
    /// Where D completes AB = CD: `C + (B − A)`.
    pub projected_d: Decimal,
}

/// Returns the ratios of the four ABCD points, or `None` with fewer.
pub fn abcd(points: &[Anchor]) -> Option<AbcdRatios> {
    let [a, b, c, d] = points else {
        return None;
    };
    let ratio =
        |num: Decimal, den: Decimal| (!den.is_zero()).then(|| round(num.abs() / den.abs(), 3));
    Some(AbcdRatios {
        bc_ab: ratio(c.price - b.price, b.price - a.price),
        cd_bc: ratio(d.price - c.price, c.price - b.price),
        projected_d: c.price + (b.price - a.price),
    })
}

/// Elliott's three rules for an impulse, checked on its six points.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ElliottRules {
    /// Wave 2 does not retrace beyond the start of wave 1.
    pub wave2_holds: bool,
    /// Wave 3 is not the shortest of waves 1, 3 and 5.
    pub wave3_not_shortest: bool,
    /// Wave 4 does not enter wave 1's price territory.
    pub wave4_no_overlap: bool,
}

/// Returns the wave labels of an Elliott impulse's six points.
pub const ELLIOTT_LABELS: [&str; 6] = ["0", "1", "2", "3", "4", "5"];

/// Checks the rules on the six points (start, waves 1 to 5) of an impulse
/// drawn up or down, or returns `None` with fewer points.
pub fn elliott_rules(points: &[Anchor]) -> Option<ElliottRules> {
    let [p0, p1, p2, p3, p4, p5] = points else {
        return None;
    };
    let up = p1.price >= p0.price;
    // Flip a down impulse so the rules read the same.
    let v = |a: &Anchor| if up { a.price } else { -a.price };
    let (w1, w3, w5) = (v(p1) - v(p0), v(p3) - v(p2), v(p5) - v(p4));
    Some(ElliottRules {
        wave2_holds: v(p2) > v(p0),
        wave3_not_shortest: w3 >= w1.min(w5),
        wave4_no_overlap: v(p4) > v(p1),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::style::{Settings, default_levels};
    use crate::tool::Tool;

    /// Returns an anchor at `time_ms` and the decimal `price`.
    fn at(time_ms: i64, price: &str) -> Anchor {
        Anchor::new(time_ms, price.parse().unwrap())
    }

    /// Retracement: 1 at the start, 0 at the end, exact in between.
    #[test]
    fn retracement_prices() {
        let levels = Settings::default().shown_levels(Tool::FibRetracement);
        let prices = fib_retracement(&at(0, "100"), &at(1, "200"), &levels, None);
        let by_level: Vec<_> = prices
            .iter()
            .map(|p| (p.level.value.to_string(), p.price.to_string()))
            .collect();
        assert_eq!(by_level[0], ("0".into(), "200".into()));
        assert_eq!(by_level[4], ("0.618".into(), "138.200".into()));
        assert_eq!(by_level[6], ("1".into(), "100".into()));
        let ticked = fib_retracement(
            &at(0, "100"),
            &at(1, "200"),
            &levels,
            Some("0.5".parse().unwrap()),
        );
        assert_eq!(ticked[1].price.to_string(), "176.5");
    }

    /// Extension projects AB from C.
    #[test]
    fn extension_prices() {
        let levels = default_levels(Tool::FibExtension);
        let prices = fib_extension(&at(0, "100"), &at(1, "150"), &at(2, "120"), &levels, None);
        let one = prices
            .iter()
            .find(|p| p.level.value == Decimal::ONE)
            .unwrap();
        assert_eq!(one.price, Decimal::new(170, 0));
        let golden = prices
            .iter()
            .find(|p| p.level.value.to_string() == "1.618")
            .unwrap();
        assert_eq!(golden.price.to_string(), "200.900");
    }

    /// Time zones fall on Fibonacci multiples of the first span in bars.
    #[test]
    fn time_zones() {
        let axis = TimeAxis::linear(0, 60_000, 0.0, 10.0).unwrap();
        let zones = fib_time_zones(
            &at(0, "1"),
            &at(120_000, "1"),
            &default_levels(Tool::FibTimeZone),
            &axis,
        );
        assert_eq!(
            &zones[..6],
            &[0, 120_000, 240_000, 360_000, 600_000, 960_000]
        );
        let flat = fib_time_zones(
            &at(0, "1"),
            &at(10_000, "1"),
            &default_levels(Tool::FibTimeZone),
            &axis,
        );
        assert_eq!(flat, [0]);
    }

    /// Sizing rounds down to lots, truncates to 8 decimals otherwise, and
    /// never risks more than planned.
    #[test]
    fn position_sizing() {
        let sizing = Sizing::default(); // 10 000, 1 %, any quantity.
        let long = position(
            Side::Long,
            "100".parse().unwrap(),
            "110".parse().unwrap(),
            "97".parse().unwrap(),
            &sizing,
        );
        assert_eq!(long.risk_reward, Some("3.33".parse().unwrap()));
        assert_eq!(long.target_percent, Decimal::TEN);
        assert_eq!(long.stop_percent, Decimal::new(3, 0));
        assert!(long.valid);
        assert_eq!(long.quantity.unwrap().to_string(), "33.33333333");
        assert!(long.amount_at_risk.unwrap() <= Decimal::ONE_HUNDRED);
        let lots = Sizing {
            lot: "5".parse().unwrap(),
            ..Sizing::default()
        };
        assert_eq!(
            quantity(&lots, "3".parse().unwrap()),
            Some(Decimal::new(30, 0))
        );
        let amount = Sizing {
            risk: "50".parse().unwrap(),
            risk_is_percent: false,
            ..Sizing::default()
        };
        assert_eq!(
            quantity(&amount, "0.4".parse().unwrap()),
            Some(Decimal::new(125, 0))
        );
        assert_eq!(quantity(&amount, Decimal::ZERO), None);
        let short = position(
            Side::Short,
            "100".parse().unwrap(),
            "90".parse().unwrap(),
            "105".parse().unwrap(),
            &sizing,
        );
        assert_eq!(short.risk_reward, Some(Decimal::TWO));
        let wrong = position(
            Side::Short,
            "100".parse().unwrap(),
            "110".parse().unwrap(),
            "95".parse().unwrap(),
            &sizing,
        );
        assert!(!wrong.valid);
    }

    /// Ranges count bars on the axis and changes exactly.
    #[test]
    fn range_stats() {
        let axis = TimeAxis::linear(0, 60_000, 0.0, 10.0).unwrap();
        let stats = range(
            &at(0, "200"),
            &at(300_000, "190.5"),
            &axis,
            Some("0.25".parse().unwrap()),
        );
        assert_eq!(stats.price_change.to_string(), "-9.5");
        assert_eq!(stats.percent_change, Decimal::new(-475, 2));
        assert_eq!(stats.ticks, Some(Decimal::new(-38, 0)));
        assert_eq!((stats.bars, stats.duration_ms), (5, 300_000));
    }

    /// Pattern math: neckline target, ABCD ratios, Elliott rules.
    #[test]
    fn patterns() {
        let hs = [
            at(0, "90"),
            at(1, "110"),
            at(2, "100"),
            at(3, "130"),
            at(4, "100"),
            at(5, "110"),
            at(6, "95"),
        ];
        let levels = head_shoulders(&hs).unwrap();
        assert_eq!(levels.target, Decimal::new(70, 0));
        let ratios = abcd(&[at(0, "100"), at(1, "110"), at(2, "104"), at(3, "116")]).unwrap();
        assert_eq!(ratios.bc_ab, Some(Decimal::new(6, 1)));
        assert_eq!(ratios.cd_bc, Some(Decimal::TWO));
        assert_eq!(ratios.projected_d, Decimal::new(114, 0));
        let good = [
            at(0, "100"),
            at(1, "110"),
            at(2, "105"),
            at(3, "125"),
            at(4, "115"),
            at(5, "130"),
        ];
        assert_eq!(
            elliott_rules(&good),
            Some(ElliottRules {
                wave2_holds: true,
                wave3_not_shortest: true,
                wave4_no_overlap: true
            })
        );
        let down: Vec<_> = good
            .iter()
            .map(|a| Anchor::new(a.time_ms, -a.price))
            .collect();
        assert!(elliott_rules(&down).unwrap().wave4_no_overlap);
        assert_eq!(elliott_rules(&good[..5]), None);
    }
}
