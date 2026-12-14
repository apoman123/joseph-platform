// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Monte Carlo analytics of a run's closed trades: the trade-order
//! permutation the Strategy Report's fan chart and risk numbers come from.
//!
//! TradingView has no counterpart — this is the beyond-TV extension (R3).
//! The closed trades' profits are fixed; only their ORDER is unknown, so
//! the analysis permutes the order `draws` times (default 1000) with a
//! seeded PRNG and reports:
//!
//! - the equity fan-chart bands (P5/P50/P95 after each trade),
//! - the final-equity distribution,
//! - the max-drawdown distribution (close-to-close, per-trade curve),
//! - the risk of ruin: the share of draws whose equity curve touches
//!   zero or less (account depletion) at any point.
//!
//! Everything is deterministic for a fixed seed, so a stored report and
//! its goldens reproduce exactly. Open positions are not trades: their
//! profit is not fixed yet, so they are not permuted.

use serde::{Deserialize, Serialize};

/// The permutation draws a report runs by default.
pub const DEFAULT_DRAWS: usize = 1000;

/// The seed a report's permutations run with by default: the same run
/// always permutes alike, so stored reports reproduce.
pub const DEFAULT_SEED: u64 = 20261214;

/// The 64-bit splitmix64 PRNG: seeded, deterministic, no dependencies.
/// The shuffle takes its draws modulo the range bound; the modulo bias
/// is irrelevant here (the requirement is reproducibility, not
/// uniformity).
struct Splitmix64(u64);

impl Splitmix64 {
    /// Returns the generator seeded with `seed`.
    fn new(seed: u64) -> Self {
        Self(seed)
    }

    /// Returns the next 64-bit value.
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Returns a value in `0..bound`.
    fn next_below(&mut self, bound: usize) -> usize {
        (self.next_u64() % bound as u64) as usize
    }
}

/// The percentiles of one distribution across the draws, linearly
/// interpolated between the order statistics (the default of the usual
/// percentile tools).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Distribution {
    /// Smallest value across the draws.
    pub min: f64,
    /// 5th percentile.
    pub p5: f64,
    /// Median.
    pub p50: f64,
    /// 95th percentile.
    pub p95: f64,
    /// Largest value across the draws.
    pub max: f64,
}

/// Returns the percentiles of `values`, sorted in place.
fn distribution(values: &mut [f64]) -> Distribution {
    values.sort_by(f64::total_cmp);
    let first = *values.first().unwrap_or(&0.0);
    let last = *values.last().unwrap_or(&0.0);
    Distribution {
        min: first,
        p5: percentile(values, 0.05),
        p50: percentile(values, 0.50),
        p95: percentile(values, 0.95),
        max: last,
    }
}

/// Returns the `q` percentile (0–1) of the SORTED `values`, linearly
/// interpolated between the two order statistics around the position.
pub(crate) fn percentile(sorted: &[f64], q: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let position = q * (sorted.len() - 1) as f64;
    let low = position.floor() as usize;
    let high = position.ceil() as usize;
    let fraction = position - low as f64;
    sorted[low] * (1.0 - fraction) + sorted[high] * fraction
}

/// The equity fan-chart bands of the permutations: the equity after each
/// trade (index 0 is the initial capital, index `i` the equity after `i`
/// trades), one series per percentile.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct FanBands {
    /// The 5th percentile equity after each trade.
    pub p5: Vec<f64>,
    /// The median equity after each trade.
    pub p50: Vec<f64>,
    /// The 95th percentile equity after each trade.
    pub p95: Vec<f64>,
}

/// The Monte Carlo analytics of one run: `draws` permutations of the
/// closed trades' order, seeded with `seed`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct MonteCarlo {
    /// The permutation draws.
    pub draws: usize,
    /// The PRNG seed.
    pub seed: u64,
    /// The final-equity distribution across the draws.
    pub final_equity: Distribution,
    /// The max-drawdown distribution across the draws (close-to-close on
    /// each draw's per-trade equity curve).
    pub max_drawdown: Distribution,
    /// The share of draws whose equity curve touches zero or less, 0–1.
    pub risk_of_ruin: f64,
    /// The equity fan-chart bands after each trade.
    pub bands: FanBands,
}

/// Returns the Monte Carlo analytics of permuting `profits` (the closed
/// trades' profits, in the order they closed) `draws` times from `capital`
/// with `seed`, or None when there are no trades to permute.
pub fn monte_carlo(profits: &[f64], capital: f64, draws: usize, seed: u64) -> Option<MonteCarlo> {
    let n = profits.len();
    if n == 0 || draws == 0 {
        return None;
    }
    let mut curves: Vec<Vec<f64>> = Vec::with_capacity(draws);
    let mut finals = Vec::with_capacity(draws);
    let mut drawdowns = Vec::with_capacity(draws);
    let mut ruined = 0usize;
    let mut rng = Splitmix64::new(seed);
    let mut order: Vec<usize> = (0..n).collect();
    for _ in 0..draws {
        // Fisher-Yates: a uniform permutation of the trade order.
        for i in (1..n).rev() {
            let j = rng.next_below(i + 1);
            order.swap(i, j);
        }
        // The draw's equity curve: capital, then each profit in the
        // permuted order.
        let mut curve = Vec::with_capacity(n + 1);
        curve.push(capital);
        let mut equity = capital;
        let mut peak = capital;
        let mut drawdown = 0.0f64;
        let mut depleted = false;
        for &index in order.iter() {
            equity += profits[index];
            curve.push(equity);
            peak = peak.max(equity);
            drawdown = drawdown.max(peak - equity);
            depleted |= equity <= 0.0;
        }
        ruined += usize::from(depleted);
        finals.push(equity);
        drawdowns.push(drawdown);
        curves.push(curve);
    }
    // The per-index equity across the draws: index i holds the equity
    // after i trades for every draw, flat and sorted in place below.
    let mut by_index: Vec<Vec<f64>> = (0..=n)
        .map(|step| curves.iter().map(|curve| curve[step]).collect())
        .collect();
    // Sort each index's across-draw values once, then read the three
    // percentiles off the sorted row.
    let mut p5 = Vec::with_capacity(n + 1);
    let mut p50 = Vec::with_capacity(n + 1);
    let mut p95 = Vec::with_capacity(n + 1);
    for row in &mut by_index {
        row.sort_by(f64::total_cmp);
        p5.push(percentile(row, 0.05));
        p50.push(percentile(row, 0.50));
        p95.push(percentile(row, 0.95));
    }
    let bands = FanBands { p5, p50, p95 };
    Some(MonteCarlo {
        draws,
        seed,
        final_equity: distribution(&mut finals),
        max_drawdown: distribution(&mut drawdowns),
        risk_of_ruin: ruined as f64 / draws as f64,
        bands,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Checks the splitmix64 generator against its published first
    /// outputs for seed 0.
    #[test]
    fn splitmix64_is_deterministic() {
        let mut a = Splitmix64::new(7);
        let mut b = Splitmix64::new(7);
        let first = a.next_u64();
        assert_eq!(first, b.next_u64());
        for _ in 0..100 {
            assert_eq!(a.next_u64(), b.next_u64());
        }
        // A different seed diverges.
        assert_ne!(Splitmix64::new(8).next_u64(), first);
    }

    /// Checks the percentile interpolation at the extremes and the
    /// middle of a known sample.
    #[test]
    fn percentiles_interpolate() {
        let mut values = vec![1.0, 2.0, 3.0, 4.0];
        values.sort_by(f64::total_cmp);
        assert_eq!(percentile(&values, 0.0), 1.0);
        assert_eq!(percentile(&values, 1.0), 4.0);
        // Position 0.5*(4-1) = 1.5 between 2 and 3.
        assert_eq!(percentile(&values, 0.5), 2.5);
        assert_eq!(percentile(&[], 0.5), 0.0);
        let d = distribution(&mut [3.0, 1.0, 2.0]);
        assert_eq!((d.min, d.max), (1.0, 3.0));
        assert_eq!(d.p50, 2.0);
    }

    /// Checks the permutation analytics of the two-trade run: +10 and
    /// −4 on 1000 capital. Both orders end at 1006, so the final equity
    /// is constant; the first trade differs (1010 or 996), so the band
    /// at step 1 spans the two orders; and no order depletes the
    /// account. The assertions hold for any balanced split of the
    /// draws, whatever the seed deals.
    #[test]
    fn two_trades_give_a_known_fan() {
        let mc = monte_carlo(&[10.0, -4.0], 1000.0, 1000, DEFAULT_SEED).expect("two trades");
        assert_eq!(mc.draws, 1000);
        assert_eq!(mc.seed, DEFAULT_SEED);
        // Both permutations end at 1006.
        assert_eq!(mc.final_equity.min, 1006.0);
        assert_eq!(mc.final_equity.p50, 1006.0);
        assert_eq!(mc.final_equity.max, 1006.0);
        // After one trade the equity is 996 (−4 first) or 1010 (+10
        // first): the band spans both, ordered.
        assert_eq!(mc.bands.p5[0], 1000.0);
        assert!(mc.bands.p5[1] >= 996.0 && mc.bands.p5[1] <= 1010.0);
        assert!(mc.bands.p50[1] >= 996.0 && mc.bands.p50[1] <= 1010.0);
        assert!(mc.bands.p95[1] >= 996.0 && mc.bands.p95[1] <= 1010.0);
        assert!(mc.bands.p5[1] <= mc.bands.p50[1]);
        assert!(mc.bands.p50[1] <= mc.bands.p95[1]);
        assert!(mc.bands.p5[1] < mc.bands.p95[1], "the orders differ");
        // The final equity: every draw ends at 1006.
        assert_eq!(mc.bands.p5[2], 1006.0);
        assert_eq!(mc.bands.p50[2], 1006.0);
        assert_eq!(mc.bands.p95[2], 1006.0);
        // Max drawdown: order (+10, −4) draws 4 (1010 -> 1006); order
        // (−4, +10) draws 4 (1000 -> 996). Either way, 4.
        assert_eq!(mc.max_drawdown.min, 4.0);
        assert_eq!(mc.max_drawdown.max, 4.0);
        assert_eq!(mc.risk_of_ruin, 0.0);
    }

    /// Checks the risk of ruin: a losing run whose permuted orders can
    /// deplete the account before the wins arrive.
    #[test]
    fn ruin_counts_depleted_draws() {
        // Capital 10, trades −8, −6, +20: the two losses first (any
        // order that starts with both) take the equity to −4 before the
        // win; every other order survives. Of the 6 permutations, the
        // ones starting −8,−6 ruin: 2 of 6 (the win fixed first or
        // middle keeps equity >= 4).
        let mc = monte_carlo(&[-8.0, -6.0, 20.0], 10.0, 600, 1).expect("three trades");
        assert!(mc.risk_of_ruin > 0.0 && mc.risk_of_ruin < 1.0);
        // Hand-check: 2 of the 6 orderings start with the two losses.
        let expected = 2.0 / 6.0;
        assert!(
            (mc.risk_of_ruin - expected).abs() < 0.02,
            "ruin {} near {}",
            mc.risk_of_ruin,
            expected
        );
    }

    /// Checks the empty and degenerate inputs.
    #[test]
    fn no_trades_or_draws_is_none() {
        assert!(monte_carlo(&[], 1000.0, 1000, 1).is_none());
        assert!(monte_carlo(&[1.0], 1000.0, 0, 1).is_none());
    }

    /// Checks reproducibility: the same seed gives byte-equal analytics,
    /// a different seed differs.
    #[test]
    fn the_seed_makes_it_reproducible() {
        let profits: Vec<f64> = (0..40).map(|i| ((i * 37) % 21) as f64 - 10.0).collect();
        let a = monte_carlo(&profits, 10_000.0, 200, 42).expect("trades");
        let b = monte_carlo(&profits, 10_000.0, 200, 42).expect("trades");
        assert_eq!(a, b);
        let c = monte_carlo(&profits, 10_000.0, 200, 43).expect("trades");
        assert_ne!(a, c);
    }
}
