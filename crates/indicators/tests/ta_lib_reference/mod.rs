// SPDX-License-Identifier: MIT
//! The parity reference columns computed in-process with the `ta-lib` crate.
//!
//! Each column is the TA-Lib call, or composition of TA-Lib calls, that
//! `tools/indicator_parity.py` makes for it, so the parity cases can run
//! against the crate as well as against the committed `reference.csv`.
//! Like the Python wrapper, a call over a composed series starts at the
//! series' first defined value, and every undefined value is `NaN`.

use joseph_indicators::Bar;
use ta_lib::{Core, MAType, OutRange, RetCode};

/// Returns the `N` outputs of the TA-Lib call `call` over a series of `len`
/// bars, each as long as the series with `NaN` before TA-Lib's first value.
///
/// `call` receives the core, the last input index and the output buffers.
fn outputs<const N: usize>(
    len: usize,
    call: impl FnOnce(&Core, usize, &mut [Vec<f64>; N]) -> Result<OutRange, RetCode>,
) -> [Vec<f64>; N] {
    let mut raw = std::array::from_fn(|_| vec![0.0; len]);
    let range = call(&Core::new(), len - 1, &mut raw).expect("TA-Lib accepts the sample");
    raw.map(|values| {
        let mut padded = vec![f64::NAN; len];
        padded[range.beg_idx..range.beg_idx + range.count].copy_from_slice(&values[..range.count]);
        padded
    })
}

/// Returns the single output of the TA-Lib call `call` over `len` bars; see
/// [`outputs`].
fn output(
    len: usize,
    call: impl FnOnce(&Core, usize, &mut [f64]) -> Result<OutRange, RetCode>,
) -> Vec<f64> {
    let [values] = outputs(len, |core, end, [out]| call(core, end, out));
    values
}

/// Returns the single output of the TA-Lib call `call` over `series` from
/// its first defined value on, with `NaN` before it.
///
/// `call` receives the core, the last input index, the defined input and
/// the output buffer.
fn of_series(
    series: &[f64],
    call: impl FnOnce(&Core, usize, &[f64], &mut [f64]) -> Result<OutRange, RetCode>,
) -> Vec<f64> {
    let start = series
        .iter()
        .position(|value| !value.is_nan())
        .expect("series has a defined value");
    let input = &series[start..];
    let mut values = vec![f64::NAN; start];
    values.extend(output(input.len(), |core, end, out| {
        call(core, end, input, out)
    }));
    values
}

/// Returns `op` applied to `a` and `b` element by element.
fn zip(a: &[f64], b: &[f64], op: impl Fn(f64, f64) -> f64) -> Vec<f64> {
    a.iter().zip(b).map(|(&x, &y)| op(x, y)).collect()
}

/// Returns the TA-Lib `WMA` of `series` over `period` bars from its first
/// defined value.
fn wma(series: &[f64], period: i32) -> Vec<f64> {
    of_series(series, |core, end, input, out| {
        core.wma(0, end, input, period, out)
    })
}

/// Returns the TA-Lib `SMA` of `series` over `period` bars from its first
/// defined value.
fn sma(series: &[f64], period: i32) -> Vec<f64> {
    of_series(series, |core, end, input, out| {
        core.sma(0, end, input, period, out)
    })
}

/// Returns the TA-Lib `EMA` of `series` over `period` bars from its first
/// defined value.
fn ema(series: &[f64], period: i32) -> Vec<f64> {
    of_series(series, |core, end, input, out| {
        core.ema(0, end, input, period, out)
    })
}

/// Returns reference column `name` (`<id>.<plot>`) over `bars`, computed with
/// the parameters `tools/indicator_parity.py` uses, or `None` when the column
/// has no `ta-lib` mapping.
pub fn column(name: &str, bars: &[Bar]) -> Option<Vec<f64>> {
    let n = bars.len();
    let field = |pick: fn(&Bar) -> f64| bars.iter().map(pick).collect::<Vec<f64>>();
    let (o, h, l, c, v) = (
        field(|bar| bar.open),
        field(|bar| bar.high),
        field(|bar| bar.low),
        field(|bar| bar.close),
        field(|bar| bar.volume),
    );
    let bbands = || {
        outputs(n, |core, end, [upper, middle, lower]| {
            core.bbands(0, end, &c, 20, 2.0, 2.0, MAType::SMA, upper, middle, lower)
        })
    };
    let atr = |period| {
        output(n, |core, end, out| {
            core.atr(0, end, &h, &l, &c, period, out)
        })
    };
    let keltner = |sign: f64| {
        zip(&ema(&c, 20), &atr(10), |basis, range| {
            basis + sign * (2.0 * range)
        })
    };
    let donchian_upper = || output(n, |core, end, out| core.max(0, end, &h, 20, out));
    let donchian_lower = || output(n, |core, end, out| core.min(0, end, &l, 20, out));
    let adx = || output(n, |core, end, out| core.adx(0, end, &h, &l, &c, 14, out));
    let aroon = || {
        outputs(n, |core, end, [down, up]| {
            core.aroon(0, end, &h, &l, 14, down, up)
        })
    };
    let rsi = || output(n, |core, end, out| core.rsi(0, end, &c, 14, out));
    let macd = || {
        outputs(n, |core, end, [macd, signal, histogram]| {
            core.macd(0, end, &c, 12, 26, 9, macd, signal, histogram)
        })
    };
    let stoch = || {
        outputs(n, |core, end, [k, d]| {
            core.stoch(0, end, &h, &l, &c, 14, 1, MAType::SMA, 3, MAType::SMA, k, d)
        })
    };
    let stoch_rsi_k = || {
        let [_, k] = outputs(n, |core, end, [fast_k, fast_d]| {
            core.stochrsi(0, end, &c, 14, 14, 3, MAType::SMA, fast_k, fast_d)
        });
        k
    };
    let median = || output(n, |core, end, out| core.medprice(0, end, &h, &l, out));
    Some(match name {
        "sma.ma" => sma(&c, 9),
        "ema.ma" => ema(&c, 9),
        "wma.ma" => wma(&c, 9),
        "dema.ma" => output(n, |core, end, out| core.dema(0, end, &c, 9, out)),
        "tema.ma" => output(n, |core, end, out| core.tema(0, end, &c, 9, out)),
        "kama.ma" => output(n, |core, end, out| core.kama(0, end, &c, 10, out)),
        "lsma.ma" => output(n, |core, end, out| core.linearreg(0, end, &c, 25, out)),
        "hma.ma" => wma(
            &zip(&wma(&c, 4), &wma(&c, 9), |fast, slow| 2.0 * fast - slow),
            3,
        ),
        "bb.basis" => bbands()[1].clone(),
        "bb.upper" => bbands()[0].clone(),
        "bb.lower" => bbands()[2].clone(),
        "bbpb.percent_b" => {
            let [upper, _, lower] = bbands();
            zip(
                &zip(&c, &lower, |x, y| x - y),
                &zip(&upper, &lower, |x, y| x - y),
                |x, y| x / y,
            )
        }
        "bbw.bandwidth" => {
            let [upper, middle, lower] = bbands();
            zip(&zip(&upper, &lower, |x, y| x - y), &middle, |x, y| {
                x / y * 100.0
            })
        }
        "kc.upper" => keltner(1.0),
        "kc.basis" => ema(&c, 20),
        "kc.lower" => keltner(-1.0),
        "dc.basis" => zip(&donchian_upper(), &donchian_lower(), |x, y| (x + y) / 2.0),
        "dc.upper" => donchian_upper(),
        "dc.lower" => donchian_lower(),
        "adx.adx" | "dmi.adx" => adx(),
        "dmi.plus_di" => output(n, |core, end, out| {
            core.plus_di(0, end, &h, &l, &c, 14, out)
        }),
        "dmi.minus_di" => output(n, |core, end, out| {
            core.minus_di(0, end, &h, &l, &c, 14, out)
        }),
        "aroon.up" => aroon()[1].clone(),
        "aroon.down" => aroon()[0].clone(),
        "psar.sar" => output(n, |core, end, out| core.sar(0, end, &h, &l, 0.02, 0.2, out)),
        "trix.trix" => {
            let log_close: Vec<f64> = c.iter().map(|value| value.ln()).collect();
            let triple = ema(&ema(&ema(&log_close, 18), 18), 18);
            of_series(&triple, |core, end, input, out| {
                core.mom(0, end, input, 1, out)
            })
            .into_iter()
            .map(|change| 10_000.0 * change)
            .collect()
        }
        "atr.atr" => atr(14),
        "rsi.rsi" => rsi(),
        "rsi.rsi_ma" => sma(&rsi(), 14),
        "macd.histogram" => macd()[2].clone(),
        "macd.macd" => macd()[0].clone(),
        "macd.signal" => macd()[1].clone(),
        "stoch.k" => stoch()[0].clone(),
        "stoch.d" => stoch()[1].clone(),
        "stochrsi.k" => stoch_rsi_k(),
        "stochrsi.d" => sma(&stoch_rsi_k(), 3),
        "cci.cci" => output(n, |core, end, out| core.cci(0, end, &h, &l, &c, 20, out)),
        "mom.mom" => output(n, |core, end, out| core.mom(0, end, &c, 10, out)),
        "roc.roc" => output(n, |core, end, out| core.roc(0, end, &c, 9, out)),
        "willr.willr" => output(n, |core, end, out| core.willr(0, end, &h, &l, &c, 14, out)),
        "uo.uo" => output(n, |core, end, out| {
            core.ultosc(0, end, &h, &l, &c, 7, 14, 28, out)
        }),
        "ppo.ppo" => output(n, |core, end, out| {
            core.ppo(0, end, &c, 10, 21, MAType::SMA, out)
        }),
        "stdev.stdev" => output(n, |core, end, out| core.stddev(0, end, &c, 20, 1.0, out)),
        "bop.bop" => output(n, |core, end, out| core.bop(0, end, &o, &h, &l, &c, out)),
        "ao.ao" => zip(&sma(&median(), 5), &sma(&median(), 34), |x, y| x - y),
        "mfi.mf" => output(n, |core, end, out| {
            core.mfi(0, end, &h, &l, &c, &v, 14, out)
        }),
        "obv.obv" => output(n, |core, end, out| core.obv(0, end, &c, &v, out))
            .into_iter()
            .map(|total| total - v[0])
            .collect(),
        "ad.ad" => output(n, |core, end, out| core.ad(0, end, &h, &l, &c, &v, out)),
        "chaikin_osc.osc" => output(n, |core, end, out| {
            core.adosc(0, end, &h, &l, &c, &v, 3, 10, out)
        }),
        _ => return None,
    })
}
