// SPDX-License-Identifier: MIT
//! Coverage for the collection natives the conformance table does not
//! reach: the remaining `matrix.*` (typed construction, inserts and
//! removals, reshape, concat, fill, swaps, reverse, copy, statistics,
//! predicates, powers, ranks, the pseudo-inverse, the Kronecker product
//! and the eigen decomposition), the statistical `array.*` (range,
//! covariance, percentrank, standardize, abs, unshift, nearest-rank
//! percentile) and the bulk `map.*` (put_all, keys, copy, clear).
//!
//! Every plot is constant across the eight bars of [`bars`], so each
//! expected value is worked by hand once.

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

/// Asserts every plot holds its expected value on every bar, to 1e-9.
fn check(want: &[f64], got: &[Vec<f64>]) {
    assert_eq!(got.len(), want.len(), "plot count");
    for (i, (g, w)) in got.iter().zip(want).enumerate() {
        for (b, v) in g.iter().enumerate() {
            assert!(
                (v - w).abs() <= 1e-9 * w.abs().max(1.0),
                "plot {i} bar {b}: got {v}, want {w}"
            );
        }
    }
}

/// The shape accessors read a fresh matrix, and the typed constructor.
#[test]
fn matrix_shape_and_accessors() {
    let p = plots(
        r#"m = matrix.new<float>(2, 3, 0.0)
m.set(0, 0, 1.0)
m.set(0, 1, 2.0)
m.set(0, 2, 3.0)
m.set(1, 0, 4.0)
m.set(1, 1, 5.0)
m.set(1, 2, 6.0)
plot(m.rows())
plot(m.columns())
plot(m.elements_count())
plot(m.is_square() ? 1 : 0)
plot(m.row(1).sum())
plot(m.col(0).sum())
plot(matrix.new<float>(2, 2, 7.0).get(1, 1))"#,
    );
    check(&[2.0, 3.0, 6.0, 0.0, 15.0, 5.0, 7.0], &p);
}

/// `add_row` and `add_col` append with an `na` index; the removals return
/// what they took out.
#[test]
fn matrix_inserts_and_removals() {
    let p = plots(
        r#"m = matrix.new<float>(2, 2, 0.0)
m.set(0, 0, 1.0)
m.set(0, 1, 2.0)
m.set(1, 0, 3.0)
m.set(1, 1, 4.0)
m.add_row(na, array.from(5.0, 6.0))
plot(m.get(2, 0) * 100 + m.get(2, 1) * 10 + m.rows())
m.add_col(na, array.from(7.0, 8.0, 9.0))
plot(m.get(0, 2) * 100 + m.get(2, 0) * 10 + m.columns())
plot(m.remove_row(0).sum())
plot(m.remove_col(0).size() * 100 + m.get(0, 0))"#,
    );
    // 3×2 after the row: [5, 6]; 3×3 after the column: [1, 2, 7] /
    // [3, 4, 8] / [5, 6, 9]; remove_row(0) took [1, 2, 7]; the matrix is
    // then 2×3 and remove_col(0) took [3, 5], leaving [4, 8] / [6, 9].
    check(&[563.0, 753.0, 10.0, 204.0], &p);
}

/// `reshape` re-cuts the elements, `concat` appends rows, `fill` writes a
/// block.
#[test]
fn matrix_reshape_concat_and_fill() {
    let p = plots(
        r#"m = matrix.new<int>(2, 3, 1)
m.reshape(3, 2)
plot(m.rows() * 10 + m.columns())
n = matrix.new<int>(1, 2, 5)
c = m.concat(n)
plot(c.rows() * 10 + c.columns())
f = matrix.new<float>(2, 2, 0.0)
f.fill(9.0, 1, 2, 0, 2)
plot(f.get(0, 0) * 10 + f.get(1, 0))"#,
    );
    check(&[32.0, 42.0, 9.0], &p);
}

/// Row and column swaps, the flat-data reverse and an independent copy.
#[test]
fn matrix_swaps_reverse_and_copy() {
    let p = plots(
        r#"m = matrix.new<float>(2, 2, 0.0)
m.set(0, 0, 1.0)
m.set(0, 1, 2.0)
m.set(1, 0, 3.0)
m.set(1, 1, 4.0)
m.swap_rows(0, 1)
plot(m.get(0, 0) * 10 + m.get(1, 0))
m.swap_columns(0, 1)
plot(m.get(0, 0) * 10 + m.get(0, 1))
m.reverse()
plot(m.get(0, 0) * 10 + m.get(1, 1))
c = m.copy()
c.set(0, 0, 99.0)
plot(m.get(0, 0) * 10 + c.get(0, 0))"#,
    );
    // [[1,2],[3,4]] → rows swapped [[3,4],[1,2]] → columns swapped
    // [[4,3],[2,1]] → reversed data [4,3,2,1] → [[1,2],[3,4]]; the copy
    // diverges from the original.
    check(&[31.0, 43.0, 14.0, 109.0], &p);
}

/// The statistics read the numbers of the matrix.
#[test]
fn matrix_statistics() {
    let p = plots(
        r#"m = matrix.new<float>(2, 2, 0.0)
m.set(0, 0, 1.0)
m.set(0, 1, 2.0)
m.set(1, 0, 3.0)
m.set(1, 1, 4.0)
plot(m.avg())
plot(m.min())
plot(m.max())
plot(m.median())
plot(m.trace())"#,
    );
    check(&[2.5, 1.0, 4.0, 2.5, 5.0], &p);
}

/// The shape predicates, on hand-built 2×2 matrices.
#[test]
fn matrix_predicates() {
    let p = plots(
        r#"b(x) => x ? 1 : 0
i = matrix.new<float>(2, 2, 0.0)
i.set(0, 0, 1.0)
i.set(1, 1, 1.0)
plot(b(i.is_identity()))
plot(b(i.is_diagonal()))
plot(b(i.is_symmetric()))
plot(b(i.is_square()))
a = matrix.new<float>(2, 2, 0.0)
a.set(0, 1, 2.0)
a.set(1, 0, -2.0)
plot(b(a.is_antisymmetric()))
d = matrix.new<float>(2, 2, 0.0)
d.set(0, 1, 1.0)
d.set(1, 0, 1.0)
plot(b(d.is_antidiagonal()))
t = matrix.new<float>(2, 2, 0.0)
t.set(0, 1, 5.0)
plot(b(t.is_triangular()))
s = matrix.new<float>(2, 2, 0.0)
s.set(0, 0, 0.25)
s.set(0, 1, 0.75)
s.set(1, 0, 0.5)
s.set(1, 1, 0.5)
plot(b(s.is_stochastic()))
z = matrix.new<float>(2, 2, 0.0)
plot(b(z.is_zero()) * 10 + b(z.is_binary()))"#,
    );
    check(&[1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 11.0], &p);
}

/// The powers, ranks, the pseudo-inverse and the Kronecker product.
#[test]
fn matrix_linear_algebra() {
    let p = plots(
        r#"m = matrix.new<float>(2, 2, 0.0)
m.set(0, 0, 1.0)
m.set(0, 1, 2.0)
m.set(1, 0, 3.0)
m.set(1, 1, 4.0)
plot(m.pow(2).get(0, 0) * 1000 + m.pow(2).get(0, 1) * 100 + m.pow(2).get(1, 0) * 10 + m.pow(2).get(1, 1))
plot(m.pow(0).get(0, 0) * 10 + m.pow(0).get(1, 1))
s = matrix.new<float>(2, 2, 0.0)
s.set(0, 0, 1.0)
s.set(0, 1, 2.0)
s.set(1, 0, 2.0)
s.set(1, 1, 4.0)
plot(m.rank() * 10 + s.rank())
i = matrix.new<float>(2, 2, 0.0)
i.set(0, 0, 1.0)
i.set(1, 1, 1.0)
plot(i.pinv().get(0, 0) * 10 + i.pinv().get(1, 1))
k = m.kron(i)
plot(k.get(0, 2) * 10 + k.get(3, 1))"#,
    );
    // m² = [[7,10],[15,22]]; m⁰ = I; m has rank 2 and the singular s has
    // rank 1; pinv(I) = I; m ⊗ I puts m's blocks on the diagonal.
    check(&[8172.0, 11.0, 21.0, 11.0, 23.0], &p);
}

/// `matrix.mult` scales, multiplies by a vector row by row.
#[test]
fn matrix_mult_forms() {
    let p = plots(
        r#"m = matrix.new<float>(2, 2, 0.0)
m.set(0, 0, 1.0)
m.set(0, 1, 2.0)
m.set(1, 0, 3.0)
m.set(1, 1, 4.0)
plot(m.mult(2.0).get(0, 0) * 10 + m.mult(2.0).get(1, 1))
v = array.from(1.0, 0.0)
plot(m.mult(v).get(0) * 10 + m.mult(v).get(1))"#,
    );
    // 2·m = [[2,4],[6,8]]; m·[1,0]ᵀ = [1, 3].
    check(&[28.0, 13.0], &p);
}

/// The eigen decomposition of a diagonal matrix: eigenvalues sorted down,
/// eigenvectors as their columns.
#[test]
fn matrix_eigen_decomposition() {
    let p = plots(
        r#"e = matrix.new<float>(2, 2, 0.0)
e.set(0, 0, 2.0)
e.set(1, 1, 3.0)
ev = e.eigenvalues()
plot(ev.get(0) * 10 + ev.get(1))
w = e.eigenvectors()
plot(w.get(0, 0) * 10 + w.get(0, 1))
plot(w.get(1, 0) * 10 + w.get(1, 1))"#,
    );
    // λ = [3, 2] down; the eigenvector of 3 is e₂ = (0,1), of 2 is
    // e₁ = (1,0), so the matrix is [[0,1],[1,0]].
    check(&[32.0, 1.0, 10.0], &p);
}

/// `submatrix` cuts an inclusive block out of the matrix.
#[test]
fn matrix_submatrix() {
    let p = plots(
        r#"m = matrix.new<int>(3, 3, 0)
m.set(0, 0, 1)
m.set(0, 1, 2)
m.set(0, 2, 3)
m.set(1, 0, 4)
m.set(1, 1, 5)
m.set(1, 2, 6)
m.set(2, 0, 7)
m.set(2, 1, 8)
m.set(2, 2, 9)
s = m.submatrix(1, 3, 1, 3)
plot(s.rows() * 10 + s.columns())
plot(s.get(0, 0) * 100 + s.get(1, 1))"#,
    );
    // Rows 1..3 and columns 1..3 give [[5,6],[8,9]].
    check(&[22.0, 509.0], &p);
}

/// The array statistics: range, percentrank, abs and the percentiles.
#[test]
fn array_statistics() {
    let p = plots(
        r#"a = array.from(1.0, 2.0, 3.0, 4.0)
plot(a.range())
plot(a.percentrank(0))
plot(a.percentrank(3))
plot(a.percentrank(1) * 3)
b = array.from(-1.0, 2.0, -3.0)
plot(b.abs().get(0) * 100 + b.abs().get(1) * 10 + b.abs().get(2))
plot(a.percentile_nearest_rank(25))
plot(a.percentile_nearest_rank(50))
plot(a.percentile_nearest_rank(75))"#,
    );
    // range 4−1; percentrank of the ends 0 and 100, of 2 is 100/3;
    // |−1|,|2|,|−3| = 1,2,3; the nearest-rank percentiles pick the
    // ceil(p·n)-th sorted value: 1, 2 and 3.
    check(&[3.0, 0.0, 100.0, 100.0, 123.0, 1.0, 2.0, 3.0], &p);
}

/// The covariance of two arrays, biased and unbiased, and the
/// standardization's exact symmetries.
#[test]
fn array_covariance_and_standardize() {
    let p = plots(
        r#"x = array.from(1.0, 3.0)
y = array.from(2.0, 6.0)
plot(x.covariance(y, true) * 10 + x.covariance(y, false))
s = array.from(1.0, 2.0, 3.0, 4.0)
z = s.standardize()
plot(z.get(1) + z.get(2))
plot(z.get(3) - z.get(0))"#,
    );
    // x and y deviate (−1,−2) and (1,2): Σ = 4, so the biased covariance
    // is 4/2 = 2 and the unbiased 4/1 = 4. Standardizing [1,2,3,4] centres
    // it: the middle two cancel exactly and the ends differ by 3/√1.25.
    check(&[24.0, 0.0, 2.6832815729997477], &p);
}

/// `unshift` prepends, `insert` splices, `clear` empties.
#[test]
fn array_mutation() {
    let p = plots(
        r#"a = array.from(2.0, 3.0)
a.unshift(1.0)
plot(a.get(0) * 100 + a.get(1) * 10 + a.get(2))
a.insert(1, 9.0)
plot(a.get(1) * 10 + a.size())
a.clear()
plot(a.size())"#,
    );
    check(&[123.0, 94.0, 0.0], &p);
}

/// `put_all` merges another map in, `keys` and `copy` read it, `clear`
/// empties it.
#[test]
fn map_bulk_operations() {
    let p = plots(
        r#"m = map.new<string, int>()
m.put("a", 1)
m.put("b", 2)
other = map.new<string, int>()
other.put("c", 3)
other.put("a", 30)
m.put_all(other)
plot(m.size() * 10 + m.get("c"))
plot(m.get("a"))
plot(m.keys().size())
c = m.copy()
c.remove("b")
plot(m.size() * 100 + c.size())
m.clear()
plot(m.size())"#,
    );
    // "a" is overwritten to 30 and "c" joins: size 3; the copy diverges
    // once "b" is removed from it.
    check(&[33.0, 30.0, 3.0, 302.0, 0.0], &p);
}
