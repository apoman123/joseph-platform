// SPDX-License-Identifier: MIT
//! Numeric parity of the built-ins against TA-Lib, an independent reference.
//!
//! `tools/indicator_parity.py` writes a deterministic 1,000-bar hourly OHLCV
//! sample (`fixtures/parity/bars.csv`) and TA-Lib 0.8.3 outputs
//! (`fixtures/parity/reference.csv`, one column per `<id>.<plot>`, computed
//! with each built-in's default inputs). This test runs every built-in with
//! its defaults over the sample and compares each plot with its column.
//!
//! # Tolerance
//!
//! A value matches when `|ours - reference| <= 1e-9 * max(1, |reference|)`.
//! Exact cases differ only by floating-point summation order (measured
//! worst case below 1e-11). Every case also pins the index of the
//! built-in's first defined value, and requires every value from there on
//! to be defined, so warmup changes are caught too.
//!
//! # Reference sources
//!
//! Every case runs twice: against `reference.csv`, and against the same
//! TA-Lib calls made in-process through the `ta-lib` crate
//! (`ta_lib_reference`), with the same alignment, pins and tolerance.
//!
//! # Alignment
//!
//! Most series match from TA-Lib's first value. Where the definitions
//! legitimately differ, the case either composes TA-Lib primitives or
//! compares after a convergence window, during which the different seed of
//! an exponential or Wilder smoother decays below the tolerance:
//!
//! | Case | Difference | Alignment |
//! |---|---|---|
//! | `hma` | TA-Lib has no Hull average | composed from TA-Lib `WMA` |
//! | `bbpb`, `bbw` | TA-Lib has no %B or bandwidth | derived from TA-Lib `BBANDS` |
//! | `kc` | TA-Lib has no Keltner channel; its `ATR` seeds differently | `EMA` ± 2 `ATR`, from bar 200 |
//! | `dc` | TA-Lib has no Donchian channel | `MAX`, `MIN` and their midpoint |
//! | `trix` | TA-Lib `TRIX` is the percent change of a triple EMA of price; the built-in is 10,000 times the change of a triple EMA of log price | composed from TA-Lib `EMA` and `MOM` on `ln(close)` |
//! | `ao` | TA-Lib has no Awesome Oscillator | `SMA` of `MEDPRICE` |
//! | `rsi.rsi_ma` | the smoothing line is an option of the built-in | TA-Lib `SMA` of `RSI` |
//! | `stochrsi.d` | TA-Lib returns only one smoothing pass | TA-Lib `SMA` of `STOCHRSI` fast %D |
//! | `obv` | TA-Lib starts the total at the first volume, the built-in at zero | reference minus the first volume |
//! | `kama` | TA-Lib seeds with the previous price and applies one step; the built-in starts at the price | from bar 250 |
//! | `atr`, `adx`, `dmi` | the built-in's true range uses the high-low range on the first bar and Wilder averages seeded by a simple mean; TA-Lib seeds Wilder sums from the second bar | from bar 350 (`atr`) or 400 (`adx`, `dmi`) |
//! | `macd` | TA-Lib starts the fast EMA so it ends its warmup with the slow one | from bar 250 |
//! | `chaikin_osc` | TA-Lib `ADOSC` seeds both EMAs with the first A/D value, not a simple mean | from bar 200 |
//! | `stoch.k`, `stochrsi`, `macd.macd`, `atr`, `mfi` | TA-Lib starts some outputs later (it starts all outputs of one call together, and `STOCHRSI` waits for a full RSI window where the built-in, like charting platforms, skips missing RSI values) | compared from TA-Lib's first value; the earlier start is pinned |
//! | `mfi` | TA-Lib counts typical-price moves below about 1e-14 as flat; the built-in compares exactly | the sample has no near-equal consecutive typical prices |
//!
//! Built-ins with no TA-Lib counterpart, or whose TA-Lib function has a
//! different definition, are excluded:
//!
//! | Built-in | Reason |
//! |---|---|
//! | `cmo` | TA-Lib `CMO` smooths gains and losses with Wilder averages; the built-in sums them over the window, so the two never converge |
//! | `psar` | TA-Lib clamps the projected stop to the prior two extremes before testing for a reversal; the built-in, like charting platforms, tests first and clamps after, so reversals can land on different bars (92 of 999 bars differ on the sample). [`psar_agrees_between_reversal_order_differences`] checks the bulk instead |
//! | `smma` | TA-Lib exposes no standalone Wilder average |
//! | `hv` | annualised by the chart's bar width; TA-Lib has no counterpart |
//! | `cmf`, `tsi`, `vwma`, `alma`, `mcginley`, `vwap`, `efi`, `pvt`, `eom`, `vosc`, `kst`, `coppock`, `fisher`, `dpo`, `mass`, `vortex`, `chop`, `ichimoku`, `supertrend`, `alligator`, `env`, `bbp`, `ma_channel`, `ma_cross`, `ema_cross`, `hamming`, `volume` and the remaining `wave2`, drawn and charted built-ins | TA-Lib has no counterpart; their hand-computed unit tests stand |

mod ta_lib_reference;

use joseph_indicators::{Bar, Context, by_id, run_batch};

/// Relative tolerance of every comparison.
const TOLERANCE: f64 = 1e-9;

/// One reference column compared with one built-in plot.
struct Case {
    /// Reference column, named `<built-in id>.<plot id>`.
    column: &'static str,
    /// Index of the built-in's first defined value.
    first: usize,
    /// First bar compared: TA-Lib's first value, or the end of a documented
    /// convergence window.
    from: usize,
}

/// Returns a case comparing `column` from bar `from`, whose built-in plot is
/// first defined at bar `first`.
const fn case(column: &'static str, first: usize, from: usize) -> Case {
    Case {
        column,
        first,
        from,
    }
}

/// Every compared series; see the module table for aligned cases.
const CASES: &[Case] = &[
    // Moving averages.
    case("sma.ma", 8, 8),
    case("ema.ma", 8, 8),
    case("wma.ma", 8, 8),
    case("dema.ma", 16, 16),
    case("tema.ma", 24, 24),
    case("kama.ma", 10, 250),
    case("lsma.ma", 24, 24),
    case("hma.ma", 10, 10),
    // Bands and channels.
    case("bb.basis", 19, 19),
    case("bb.upper", 19, 19),
    case("bb.lower", 19, 19),
    case("bbpb.percent_b", 19, 19),
    case("bbw.bandwidth", 19, 19),
    case("kc.upper", 19, 200),
    case("kc.basis", 19, 19),
    case("kc.lower", 19, 200),
    case("dc.basis", 19, 19),
    case("dc.upper", 19, 19),
    case("dc.lower", 19, 19),
    // Trend.
    case("adx.adx", 27, 400),
    case("dmi.adx", 27, 400),
    case("dmi.plus_di", 14, 400),
    case("dmi.minus_di", 14, 400),
    case("aroon.up", 14, 14),
    case("aroon.down", 14, 14),
    case("trix.trix", 52, 52),
    // Oscillators and volatility.
    case("atr.atr", 13, 350),
    case("rsi.rsi", 14, 14),
    case("rsi.rsi_ma", 27, 27),
    case("macd.histogram", 33, 250),
    case("macd.macd", 25, 250),
    case("macd.signal", 33, 250),
    case("stoch.k", 13, 15),
    case("stoch.d", 15, 15),
    case("stochrsi.k", 17, 29),
    case("stochrsi.d", 19, 31),
    case("cci.cci", 19, 19),
    case("mom.mom", 10, 10),
    case("roc.roc", 9, 9),
    case("willr.willr", 13, 13),
    case("uo.uo", 28, 28),
    case("ppo.ppo", 20, 20),
    case("stdev.stdev", 19, 19),
    case("bop.bop", 0, 0),
    case("ao.ao", 33, 33),
    // Volume.
    case("mfi.mf", 13, 14),
    case("obv.obv", 0, 0),
    case("ad.ad", 0, 0),
    case("chaikin_osc.osc", 9, 200),
];

/// Reference column of the Parabolic SAR, compared in bulk only.
const PSAR: &str = "psar.sar";

/// Smallest share of bars on which the Parabolic SAR must match TA-Lib.
const PSAR_AGREEMENT: f64 = 0.85;

/// A parsed CSV file: its header and one column of numbers per header cell.
struct Table {
    /// Column names in file order.
    names: Vec<String>,
    /// Column values; an empty cell is `NaN`.
    columns: Vec<Vec<f64>>,
}

impl Table {
    /// Returns the fixture `name` under `tests/fixtures/parity`.
    ///
    /// # Panics
    ///
    /// Panics if the file is missing or holds a cell that is not a number.
    fn read(name: &str) -> Self {
        let path = format!(
            "{}/tests/fixtures/parity/{name}",
            env!("CARGO_MANIFEST_DIR")
        );
        let text = std::fs::read_to_string(&path).expect("parity fixture is committed");
        let mut lines = text.lines();
        let names: Vec<String> = lines
            .next()
            .expect("fixture has a header")
            .split(',')
            .map(String::from)
            .collect();
        let mut columns = vec![Vec::new(); names.len()];
        for line in lines {
            let cells: Vec<&str> = line.split(',').collect();
            assert_eq!(cells.len(), names.len(), "{name}: ragged row");
            for (column, cell) in columns.iter_mut().zip(cells) {
                column.push(if cell.is_empty() {
                    f64::NAN
                } else {
                    cell.parse().expect("fixture cells are numbers")
                });
            }
        }
        Self { names, columns }
    }

    /// Returns column `name`.
    ///
    /// # Panics
    ///
    /// Panics if the table has no such column.
    fn column(&self, name: &str) -> &[f64] {
        let index = self
            .names
            .iter()
            .position(|candidate| candidate == name)
            .unwrap_or_else(|| panic!("no fixture column `{name}`"));
        &self.columns[index]
    }
}

/// Returns the sample bars of `bars.csv`.
fn sample_bars() -> Vec<Bar> {
    let table = Table::read("bars.csv");
    let column = |name| table.column(name);
    let (time, open, high, low, close, volume) = (
        column("time_ms"),
        column("open"),
        column("high"),
        column("low"),
        column("close"),
        column("volume"),
    );
    (0..time.len())
        .map(|index| {
            Bar::new(
                time[index] as i64,
                open[index],
                high[index],
                low[index],
                close[index],
                volume[index],
            )
        })
        .collect()
}

/// Returns the `ta-lib` crate's value of every reference column over `bars`.
///
/// # Panics
///
/// Panics if a column has no mapping in `ta_lib_reference`.
fn ta_lib_table(bars: &[Bar]) -> Table {
    let names: Vec<String> = CASES
        .iter()
        .map(|case| case.column)
        .chain([PSAR])
        .map(String::from)
        .collect();
    let columns = names
        .iter()
        .map(|name| {
            ta_lib_reference::column(name, bars)
                .unwrap_or_else(|| panic!("no `ta-lib` mapping for `{name}`"))
        })
        .collect();
    Table { names, columns }
}

/// Returns the default-input output of plot `column` (`<id>.<plot>`) over `bars`.
fn built_in_series(column: &str, bars: &[Bar]) -> Vec<f64> {
    let (id, plot) = column.split_once('.').expect("column is `<id>.<plot>`");
    let builtin = by_id(id).unwrap_or_else(|| panic!("`{id}` is not registered"));
    let index = builtin
        .spec
        .plots
        .iter()
        .position(|candidate| candidate.id == plot)
        .unwrap_or_else(|| panic!("`{id}` has no plot `{plot}`"));
    let context = Context {
        interval_ms: 3_600_000,
        ..Context::default()
    };
    run_batch(builtin, &[], &context, bars)
        .expect("defaults resolve")
        .plots
        .swap_remove(index)
}

/// Returns whether `actual` matches `expected` within [`TOLERANCE`].
fn matches(actual: f64, expected: f64) -> bool {
    (actual - expected).abs() <= TOLERANCE * expected.abs().max(1.0)
}

/// Checks that the fixtures cover exactly the listed cases.
#[test]
fn every_reference_column_has_a_case() {
    let reference = Table::read("reference.csv");
    let mut listed: Vec<&str> = CASES.iter().map(|case| case.column).collect();
    listed.push(PSAR);
    let mut names: Vec<&str> = reference.names.iter().map(String::as_str).collect();
    names.sort_unstable();
    listed.sort_unstable();
    assert_eq!(names, listed, "reference columns and cases differ");
    assert_eq!(sample_bars().len(), 1_000);
}

/// Checks that every case and the Parabolic SAR have a `ta-lib` mapping.
#[test]
fn every_case_has_a_ta_lib_mapping() {
    let bars = sample_bars();
    let unmapped: Vec<&str> = CASES
        .iter()
        .map(|case| case.column)
        .chain([PSAR])
        .filter(|name| ta_lib_reference::column(name, &bars).is_none())
        .collect();
    assert!(unmapped.is_empty(), "no `ta-lib` mapping for {unmapped:?}");
}

/// Checks every case against `reference.csv`; see [`assert_cases_match`].
#[test]
fn built_ins_match_ta_lib() {
    assert_cases_match(&Table::read("reference.csv"));
}

/// Checks every case against the `ta-lib` crate; see [`assert_cases_match`].
#[test]
fn built_ins_match_the_ta_lib_crate() {
    assert_cases_match(&ta_lib_table(&sample_bars()));
}

/// Checks every case against `reference`: the built-in's warmup ends at
/// `first`, and from `from` on every value matches TA-Lib within the
/// tolerance.
fn assert_cases_match(reference: &Table) {
    let bars = sample_bars();
    let mut failures = Vec::new();
    for case in CASES {
        let ours = built_in_series(case.column, &bars);
        let expected = reference.column(case.column);
        let first = ours.iter().position(|value| !value.is_nan());
        if first != Some(case.first) {
            failures.push(format!(
                "{}: first value at {first:?}, expected {}",
                case.column, case.first
            ));
        }
        if let Some(gap) = (case.first..ours.len()).find(|&index| ours[index].is_nan()) {
            failures.push(format!("{}: missing value at bar {gap}", case.column));
        }
        let mismatches: Vec<usize> = (case.from..ours.len())
            .filter(|&index| !matches(ours[index], expected[index]))
            .collect();
        if let Some(&index) = mismatches.first() {
            failures.push(format!(
                "{}: {} mismatches from bar {index}: {} vs TA-Lib {}",
                case.column,
                mismatches.len(),
                ours[index],
                expected[index]
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Checks the Parabolic SAR against `reference.csv`; see
/// [`assert_psar_agrees`].
#[test]
fn psar_agrees_between_reversal_order_differences() {
    assert_psar_agrees(&Table::read("reference.csv"));
}

/// Checks the Parabolic SAR against the `ta-lib` crate; see
/// [`assert_psar_agrees`].
#[test]
fn psar_agrees_with_the_ta_lib_crate() {
    assert_psar_agrees(&ta_lib_table(&sample_bars()));
}

/// Checks that the Parabolic SAR matches TA-Lib's column in `reference` on
/// the bulk of the sample.
///
/// The two differ only in whether the projected stop is clamped before or
/// after the reversal test (see the module table), which shifts a reversal
/// now and then; between such shifts both trail the same extremes with the
/// same acceleration, so most bars must agree exactly.
fn assert_psar_agrees(reference: &Table) {
    let bars = sample_bars();
    let ours = built_in_series(PSAR, &bars);
    let expected = reference.column(PSAR);
    assert_eq!(ours.iter().position(|value| !value.is_nan()), Some(1));
    let agreeing = (1..ours.len())
        .filter(|&index| matches(ours[index], expected[index]))
        .count();
    let share = agreeing as f64 / (ours.len() - 1) as f64;
    assert!(
        share >= PSAR_AGREEMENT,
        "only {agreeing} of {} bars agree",
        ours.len() - 1
    );
}
