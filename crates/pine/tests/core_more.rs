// SPDX-License-Identifier: MIT
//! Coverage for the core natives conformance does not reach:
//! `color.from_gradient` (the mix, the clamping and the degenerate range)
//! and `math.random` (bounds, seeded and unseeded).

mod common;

use common::{from_closes, h1};
use joseph_pine::{Bar, Inputs};

/// The eight hand-made bars every case runs on (the conformance closes).
fn bars() -> Vec<Bar> {
    from_closes(&[10.0, 12.0, 11.0, 13.0, 15.0, 14.0, 16.0, 18.0])
}

/// Runs `body` as a v6 indicator on [`bars`] and returns its plots.
fn plots(body: &str) -> Vec<Vec<f64>> {
    let src = format!("//@version=6\nindicator(\"case\")\n{body}");
    let script = common::compile(&src);
    let mut study = script.study(&Inputs::default());
    let out = study.run(&bars(), h1());
    if let Some(e) = study.error() {
        panic!("runtime error: {e}\n--- script ---\n{src}");
    }
    out.plots
}

/// `color.from_gradient` mixes the two colours by the clamped position of
/// the value; white is `0xFFFFFFFF` and v6's `color.black` `0x363A45FF`,
/// so the halfway red channel rounds 154.5 up to 155.
#[test]
fn color_from_gradient_mixes_and_clamps() {
    let p = plots(
        r#"plot(color.r(color.from_gradient(50.0, 0.0, 100.0, color.white, color.black)))
plot(color.g(color.from_gradient(50.0, 0.0, 100.0, color.white, color.black)))
plot(color.b(color.from_gradient(50.0, 0.0, 100.0, color.white, color.black)))
plot(color.r(color.from_gradient(200.0, 0.0, 100.0, color.white, color.black)))
plot(color.r(color.from_gradient(-50.0, 0.0, 100.0, color.white, color.black)))
plot(color.r(color.from_gradient(5.0, 7.0, 7.0, color.white, color.black)))
plot(color.r(color.from_gradient(25.0, 0.0, 100.0, color.white, color.black)))"#,
    );
    // t = 0.5: r 255→54 gives 154.5 → 155, g 255→58 gives 156.5 → 157,
    // b 255→69 gives 162; t clamps to 1 (54), to 0 (255) and to 0 on a
    // degenerate range; t = 0.25 gives 204.75 → 205.
    let want = [155.0, 157.0, 162.0, 54.0, 255.0, 255.0, 205.0];
    assert_eq!(p.len(), want.len());
    for (i, (g, w)) in p.iter().zip(want).enumerate() {
        for (b, v) in g.iter().enumerate() {
            assert!((v - w).abs() < 1e-9, "plot {i} bar {b}: got {v}, want {w}");
        }
    }
}

/// `math.random` stays inside its bounds, seeded or not.
#[test]
fn math_random_stays_in_range() {
    let p = plots(
        r#"plot(math.random(0.0, 1.0))
plot(math.random(10.0, 20.0, 42))
plot(math.random())"#,
    );
    let ranges = [(0.0, 1.0), (10.0, 20.0), (0.0, 1.0)];
    assert_eq!(p.len(), ranges.len());
    for (i, (g, (lo, hi))) in p.iter().zip(ranges).enumerate() {
        for (b, v) in g.iter().enumerate() {
            assert!(!v.is_nan(), "plot {i} bar {b} is na");
            assert!(
                (lo..hi).contains(v),
                "plot {i} bar {b}: {v} outside [{lo}, {hi})"
            );
        }
    }
}
