// SPDX-License-Identifier: MIT
//! Corporate-action price bases from matched provider daily evidence.
//!
//! A factor is the provider's adjusted daily close divided by its raw daily
//! close for the same instrument and session (Fugle documents this ratio;
//! Alpaca's raw and split bars give the split ratio). Factors are never
//! inferred from adjacent price jumps, and missing evidence is never unity:
//! it is a data error. Historical constituents are normalized before
//! aggregation, so a weekly or intraday aggregate cannot straddle two bases;
//! the current exchange session keeps native prices.
//!
//! [`BasisTracker`] keeps the batch's `price_adjustment_epoch_ms` stable
//! while a source's recent factors are unchanged, checking the latest 30 days
//! once per fifteen-minute epoch, and moves it when they change or cannot be
//! read, so charts refetch their loaded range on the new basis.

use crate::{Clock, MarketError, calendar::ExchangeCalendar};
use futures_util::future::BoxFuture;
use joseph_contracts::{Candle, Instrument, Timeframe};
use num_bigint::BigUint;
use rust_decimal::Decimal;
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    future::Future,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};
use tokio::task::JoinHandle;

/// Fifteen-minute UTC cache epoch, shared with chart-history invalidation.
pub const REFRESH_MS: u64 = 900_000;
/// Recent sessions whose factors are compared once per epoch.
pub const BASIS_WINDOW_MS: u64 = 30 * DAY_MS;
/// A basis older than this is not compared; its history is reloaded.
pub const BASIS_MAX_AGE_MS: u64 = 366 * DAY_MS;
/// One civil day in milliseconds.
const DAY_MS: u64 = 86_400_000;
/// Instrument and session pairs kept in the factor cache.
const MAX_FACTORS: usize = 8_192;
/// Evidence loads one call may make while epochs keep ending under it.
const EPOCH_ATTEMPTS: usize = 4;

/// Positive factors by daily session start in UTC epoch milliseconds.
pub type Factors = BTreeMap<u64, Decimal>;

/// Locks `mutex`, recovering the data of a panicked holder.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Returns exchange-local midnight of the date containing `now_ms` on
/// `calendar`, or UTC midnight for a continuous market. The previous session
/// stays historical before the open and on weekends.
pub fn today_start(calendar: Option<&ExchangeCalendar>, now_ms: u64) -> u64 {
    calendar
        .and_then(|calendar| calendar.local_midnight(now_ms))
        .unwrap_or(now_ms - now_ms % DAY_MS)
}

/// Significant digits of Python's default decimal context, in which the
/// Market service derives and applies adjustment factors.
const PYTHON_DIGITS: u32 = 28;
/// Largest scale of a `Decimal`.
const MAX_SCALE: u32 = 28;

/// Returns ten to the power `exponent`.
fn ten_to(exponent: u32) -> BigUint {
    BigUint::from(10_u32).pow(exponent)
}

/// Returns the magnitude of `value`'s mantissa and its scale.
fn parts(value: Decimal) -> (BigUint, u32) {
    (
        BigUint::from(value.mantissa().unsigned_abs()),
        value.scale(),
    )
}

/// Rounds the exact quotient `numerator / denominator` (a positive
/// denominator), negated when `negative`, as Python's default decimal
/// context rounds a result: to 28 significant digits, ties to even. The
/// result drops trailing zeros. Returns None when the rounded value does
/// not fit a `Decimal`.
fn python_quotient(negative: bool, numerator: &BigUint, denominator: &BigUint) -> Option<Decimal> {
    if *numerator == BigUint::ZERO {
        return Some(Decimal::ZERO);
    }
    let low = ten_to(PYTHON_DIGITS - 1);
    let high = ten_to(PYTHON_DIGITS);
    let width = |value: &BigUint| i64::try_from(value.to_str_radix(10).len()).unwrap_or(i64::MAX);
    // Decimal exponent that puts 28 digits before the point.
    let mut exponent = i64::from(PYTHON_DIGITS) - width(numerator) + width(denominator);
    loop {
        let quotient = shifted(numerator, denominator, exponent)?.0;
        if quotient >= high {
            exponent -= 1;
        } else if quotient < low {
            exponent += 1;
        } else {
            break;
        }
    }
    // A Decimal holds at most 28 decimal places, so a value below 0.1 keeps
    // fewer significant digits than Python's; it is still rounded once.
    let exponent = exponent.min(i64::from(MAX_SCALE));
    let (mut quotient, remainder, divisor) = shifted(numerator, denominator, exponent)?;
    let twice = remainder * 2_u32;
    if twice > divisor || (twice == divisor && quotient.bit(0)) {
        quotient += 1_u32;
    }
    if exponent < 0 {
        quotient *= ten_to(u32::try_from(exponent.unsigned_abs()).ok()?);
    }
    let mantissa = i128::try_from(quotient).ok()?;
    let mantissa = if negative { -mantissa } else { mantissa };
    let scale = u32::try_from(exponent.max(0)).ok()?;
    Decimal::try_from_i128_with_scale(mantissa, scale)
        .ok()
        .map(|value| value.normalize())
}

/// Returns the integer quotient, remainder and divisor of
/// `numerator * 10^exponent / denominator`.
fn shifted(
    numerator: &BigUint,
    denominator: &BigUint,
    exponent: i64,
) -> Option<(BigUint, BigUint, BigUint)> {
    let shift = u32::try_from(exponent.unsigned_abs()).ok()?;
    let (scaled, divisor) = if exponent >= 0 {
        (numerator * ten_to(shift), denominator.clone())
    } else {
        (numerator.clone(), denominator * ten_to(shift))
    };
    Some((&scaled / &divisor, &scaled % &divisor, divisor))
}

/// Multiplies `left` by `right` and rounds the exact product once, as the
/// Market service's Python arithmetic does (28 significant digits, ties to
/// even, no trailing zeros). `rust_decimal` keeps up to 29 digits and
/// rounds its own product first, so its result can differ from Python's in
/// the last digit.
pub fn python_mul(left: Decimal, right: Decimal) -> Decimal {
    let ((a, left_scale), (b, right_scale)) = (parts(left), parts(right));
    let negative = left.is_sign_negative() != right.is_sign_negative();
    python_quotient(negative, &(a * b), &ten_to(left_scale + right_scale)).unwrap_or(left * right)
}

/// Divides `left` by `right` and rounds the exact quotient once, as the
/// Market service's Python arithmetic does. Returns None for a zero divisor.
pub fn python_div(left: Decimal, right: Decimal) -> Option<Decimal> {
    if right.is_zero() {
        return None;
    }
    let ((a, left_scale), (b, right_scale)) = (parts(left), parts(right));
    let negative = left.is_sign_negative() != right.is_sign_negative();
    python_quotient(
        negative,
        &(a * ten_to(right_scale)),
        &(b * ten_to(left_scale)),
    )
    .or_else(|| left.checked_div(right))
}

/// Derives factors from the `raw` and provider-`adjusted` daily closes of
/// the same instrument and sessions. Returns DataError when the observations
/// differ in identity or sessions, are not daily, or have a nonpositive close.
pub fn daily_factors(raw: &[Candle], adjusted: &[Candle]) -> Result<Factors, MarketError> {
    let originals: BTreeMap<u64, &Candle> = raw.iter().map(|bar| (bar.start_ms, bar)).collect();
    let restored: BTreeMap<u64, &Candle> = adjusted.iter().map(|bar| (bar.start_ms, bar)).collect();
    let mut identities = raw.iter().chain(adjusted).map(|bar| &bar.instrument_id);
    let first = identities.next();
    if !originals.keys().eq(restored.keys())
        || originals.len() != raw.len()
        || restored.len() != adjusted.len()
        || identities.any(|identity| Some(identity) != first)
    {
        return Err(MarketError::DataError("adjustment daily sessions differ"));
    }
    originals
        .iter()
        .map(|(start, bar)| {
            let other = restored[start];
            if bar.timeframe != Timeframe::Day
                || other.timeframe != Timeframe::Day
                || bar.close <= Decimal::ZERO
                || other.close <= Decimal::ZERO
            {
                return Err(MarketError::DataError("invalid daily adjustment evidence"));
            }
            let factor = python_div(other.close, bar.close)
                .ok_or(MarketError::DataError("invalid daily adjustment evidence"))?;
            Ok((*start, factor))
        })
        .collect()
}

/// Factor cache of one normalizer, bounded and ordered by last use.
#[derive(Default)]
struct FactorCache {
    /// Epoch of the cached factors, None before first use.
    epoch: Option<u64>,
    /// Factor and last-use stamp by instrument and session start.
    factors: HashMap<(Instrument, u64), (Decimal, u64)>,
    /// Keys by last-use stamp, oldest first.
    order: BTreeMap<u64, (Instrument, u64)>,
    /// Next last-use stamp.
    stamp: u64,
}

impl FactorCache {
    /// Starts epoch `epoch`, dropping the factors of any other epoch.
    fn enter(&mut self, epoch: u64) {
        if self.epoch != Some(epoch) {
            self.factors.clear();
            self.order.clear();
            self.epoch = Some(epoch);
        }
    }

    /// Stores or refreshes `factor` for `key` as the most recently used.
    fn put(&mut self, key: (Instrument, u64), factor: Decimal) {
        self.stamp += 1;
        if let Some((_, old)) = self.factors.insert(key.clone(), (factor, self.stamp)) {
            self.order.remove(&old);
        }
        self.order.insert(self.stamp, key);
    }

    /// Returns the factor of `key` and marks it as most recently used.
    fn touch(&mut self, key: &(Instrument, u64)) -> Option<Decimal> {
        let (factor, _) = *self.factors.get(key)?;
        self.put(key.clone(), factor);
        Some(factor)
    }

    /// Drops the least recently used entries beyond the cache bound.
    fn evict(&mut self) {
        while self.factors.len() > MAX_FACTORS {
            let Some((_, key)) = self.order.pop_first() else {
                break;
            };
            self.factors.remove(&key);
        }
    }
}

/// Caches daily factors per epoch and adjusts historical OHLC without
/// altering the tape: turnover, trade counts and buy-volume attribution keep
/// their reported values, and current-session prices stay native. One lock
/// per instrument coalesces concurrent loads of different timeframes.
pub struct DailyPriceNormalizer {
    /// UTC clock deciding the current session and the epoch.
    clock: Arc<dyn Clock>,
    /// Bounded factor cache of the current epoch.
    cache: Mutex<FactorCache>,
    /// Per-instrument locks coalescing evidence loads.
    locks: Mutex<HashMap<Instrument, Arc<tokio::sync::Mutex<()>>>>,
}

impl DailyPriceNormalizer {
    /// Creates an empty normalizer on the UTC `clock`, without any I/O.
    pub fn new(clock: Arc<dyn Clock>) -> Self {
        Self {
            clock,
            cache: Mutex::default(),
            locks: Mutex::default(),
        }
    }

    /// Returns the evidence lock of `instrument`.
    fn instrument_lock(&self, instrument: &Instrument) -> Arc<tokio::sync::Mutex<()>> {
        lock(&self.locks)
            .entry(instrument.clone())
            .or_default()
            .clone()
    }

    /// Returns the factors of the daily session `starts` of `instrument` on
    /// `calendar`: confirmed factors for past sessions and unity for the
    /// current one, which needs no request. `load(start, end)` reads the
    /// confirmed factors of the sessions in `[start, end)`. An epoch that
    /// ends during a load restarts the cache with the evidence just read, so
    /// one call never mixes epochs. Returns DataError when a past factor is
    /// missing or invalid or the epochs kept ending, and the loader's error
    /// when it fails.
    pub async fn ratios<F, Fut>(
        &self,
        instrument: &Instrument,
        calendar: &ExchangeCalendar,
        starts: &BTreeSet<u64>,
        mut load: F,
    ) -> Result<Factors, MarketError>
    where
        F: FnMut(u64, u64) -> Fut,
        Fut: Future<Output = Result<Factors, MarketError>>,
    {
        let current = today_start(Some(calendar), self.clock.now_ms());
        let needed: BTreeSet<u64> = starts.range(..current).copied().collect();
        let mut selected = Factors::new();
        if !needed.is_empty() {
            let instrument_lock = self.instrument_lock(instrument);
            let _held = instrument_lock.lock().await;
            let mut settled = false;
            for _ in 0..EPOCH_ATTEMPTS {
                let epoch = self.clock.now_ms() / REFRESH_MS;
                let missing: Vec<u64> = {
                    let mut cache = lock(&self.cache);
                    cache.enter(epoch);
                    needed
                        .iter()
                        .copied()
                        .filter(|start| !cache.factors.contains_key(&(instrument.clone(), *start)))
                        .collect()
                };
                let (Some(&first), Some(&last)) = (missing.first(), missing.last()) else {
                    settled = true;
                    break;
                };
                let end = calendar
                    .end_of(Timeframe::Day, last)
                    .ok_or(MarketError::DataError(
                        "adjustment session is outside the calendar",
                    ))?;
                let factors = load(first, end).await?;
                if missing.iter().any(|start| {
                    factors
                        .get(start)
                        .is_none_or(|factor| *factor <= Decimal::ZERO)
                }) {
                    return Err(MarketError::DataError(
                        "missing confirmed daily adjustment factor",
                    ));
                }
                let mut cache = lock(&self.cache);
                cache.enter(self.clock.now_ms() / REFRESH_MS);
                for (start, factor) in factors {
                    cache.put((instrument.clone(), start), factor);
                }
            }
            if !settled {
                return Err(MarketError::DataError(
                    "adjustment evidence kept expiring; retry history",
                ));
            }
            let mut cache = lock(&self.cache);
            for start in &needed {
                let factor =
                    cache
                        .touch(&(instrument.clone(), *start))
                        .ok_or(MarketError::DataError(
                            "missing confirmed daily adjustment factor",
                        ))?;
                selected.insert(*start, factor);
            }
            cache.evict();
        }
        Ok(starts
            .iter()
            .map(|start| (*start, selected.get(start).copied().unwrap_or(Decimal::ONE)))
            .collect())
    }

    /// Normalizes the past-session constituents `bars` of one instrument on
    /// `calendar` with factors read by `load`, before any aggregation. Past
    /// bars gain the `.adjusted` source suffix; current-session bars stay
    /// native. With `split_volume` share volume is divided by the factor, as
    /// a split-adjusted provider reports it. Returns InvalidRequest for bars
    /// of several instruments or longer than a day, and DataError when
    /// evidence is missing.
    pub async fn adjust<F, Fut>(
        &self,
        bars: Vec<Candle>,
        calendar: &ExchangeCalendar,
        load: F,
        split_volume: bool,
    ) -> Result<Vec<Candle>, MarketError>
    where
        F: FnMut(u64, u64) -> Fut,
        Fut: Future<Output = Result<Factors, MarketError>>,
    {
        let Some(first) = bars.first() else {
            return Ok(bars);
        };
        let instrument = first.instrument_id.clone();
        if bars.iter().any(|bar| {
            bar.instrument_id != instrument
                || matches!(bar.timeframe, Timeframe::Week | Timeframe::Month)
        }) {
            return Err(MarketError::InvalidRequest(
                "adjust one instrument's constituents before aggregation",
            ));
        }
        let days = bars
            .iter()
            .map(|bar| calendar.floor(Timeframe::Day, bar.start_ms))
            .collect::<Option<Vec<u64>>>()
            .ok_or(MarketError::DataError(
                "adjusted bar is outside the calendar",
            ))?;
        let starts: BTreeSet<u64> = days.iter().copied().collect();
        let selected = self.ratios(&instrument, calendar, &starts, load).await?;
        let current = today_start(Some(calendar), self.clock.now_ms());
        Ok(bars
            .into_iter()
            .zip(days)
            .map(|(mut bar, day)| {
                let factor = selected.get(&day).copied().unwrap_or(Decimal::ONE);
                for price in [&mut bar.open, &mut bar.high, &mut bar.low, &mut bar.close] {
                    *price = python_mul(*price, factor);
                }
                if split_volume {
                    bar.base_volume =
                        python_div(bar.base_volume, factor).unwrap_or(bar.base_volume);
                    bar.taker_buy_base_volume = bar
                        .taker_buy_base_volume
                        .map(|volume| python_div(volume, factor).unwrap_or(volume));
                }
                if day < current {
                    bar.source = bar.source.adjusted();
                }
                bar
            })
            .collect())
    }
}

/// Tells whether a provider's factors changed between the `previous`
/// reading, taken on the exchange date starting at `previous_today_ms`, and
/// the `current` one. A session that was current at the previous reading
/// carried native prices (factor one); other sessions absent from `previous`
/// were not compared and are skipped.
pub fn basis_changed(previous: &Factors, previous_today_ms: u64, current: &Factors) -> bool {
    current.iter().any(|(start, factor)| {
        let old = match previous.get(start) {
            Some(old) => *old,
            None if *start < previous_today_ms => return false,
            None => Decimal::ONE,
        };
        *factor != old
    })
}

/// Reads one window of current factors; None when the evidence is unavailable.
pub type BasisRead = Arc<dyn Fn(u64, u64) -> BoxFuture<'static, Option<Factors>> + Send + Sync>;

/// Corporate-action basis of one instrument's adjusted history.
struct Basis {
    /// Epoch of the last check.
    epoch: u64,
    /// Start of the epoch in which the basis was established.
    since_ms: u64,
    /// Exchange-local midnight of the date of the last check.
    today_ms: u64,
    /// Factors read at the last check, None when unknown.
    factors: Option<Factors>,
    /// Background read of the baseline factors, if still pending.
    pending: Option<JoinHandle<Option<Factors>>>,
}

/// Result of one basis check.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BasisCheck {
    /// Start of the epoch in which the current basis was established, the
    /// batch's `price_adjustment_epoch_ms`.
    pub since_ms: u64,
    /// True when cached adjusted history of the instrument must be dropped.
    pub invalidated: bool,
}

/// Tracks the price basis of each instrument's adjusted history.
#[derive(Default)]
pub struct BasisTracker {
    /// Basis by instrument.
    bases: Mutex<HashMap<Instrument, Basis>>,
    /// Per-instrument locks serializing checks.
    locks: Mutex<HashMap<Instrument, Arc<tokio::sync::Mutex<()>>>>,
}

impl BasisTracker {
    /// Creates a tracker without any known basis.
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the start of the epoch in which the current basis of
    /// `instrument` was established, or None before its first check.
    pub fn since_ms(&self, instrument: &Instrument) -> Option<u64> {
        lock(&self.bases)
            .get(instrument)
            .map(|basis| basis.since_ms)
    }

    /// Returns the current check of `instrument` when `epoch` was checked.
    fn fresh(&self, instrument: &Instrument, epoch: u64) -> Option<BasisCheck> {
        lock(&self.bases)
            .get(instrument)
            .filter(|basis| basis.epoch == epoch)
            .map(|basis| BasisCheck {
                since_ms: basis.since_ms,
                invalidated: false,
            })
    }

    /// Checks the basis of `instrument` on `calendar` at `now_ms` once per
    /// epoch with `read`. The first use invalidates whatever was cached and
    /// reads the baseline in the background, so a cold chart does not wait.
    /// Later epochs compare the recent factors with the previous reading
    /// and keep the basis epoch only when none changed and both were read.
    pub async fn check(
        &self,
        instrument: &Instrument,
        calendar: Option<&ExchangeCalendar>,
        now_ms: u64,
        read: BasisRead,
    ) -> BasisCheck {
        let epoch = now_ms / REFRESH_MS;
        if let Some(check) = self.fresh(instrument, epoch) {
            return check;
        }
        let instrument_lock = lock(&self.locks)
            .entry(instrument.clone())
            .or_default()
            .clone();
        let _held = instrument_lock.lock().await;
        if let Some(check) = self.fresh(instrument, epoch) {
            return check;
        }
        let today = today_start(calendar, now_ms);
        let started = epoch * REFRESH_MS;
        let previous = lock(&self.bases).remove(instrument);
        let Some(mut basis) = previous else {
            let baseline = read(today.saturating_sub(BASIS_WINDOW_MS), today);
            let pending = tokio::spawn(baseline);
            lock(&self.bases).insert(
                instrument.clone(),
                Basis {
                    epoch,
                    since_ms: started,
                    today_ms: today,
                    factors: None,
                    pending: Some(pending),
                },
            );
            return BasisCheck {
                since_ms: started,
                invalidated: true,
            };
        };
        let mut previous = basis.factors.take();
        if let Some(pending) = basis.pending.take() {
            previous = pending.await.ok().flatten();
        }
        let mut current = None;
        if previous.is_some() && now_ms.saturating_sub(basis.today_ms) < BASIS_MAX_AGE_MS {
            let from = today
                .saturating_sub(BASIS_WINDOW_MS)
                .min(basis.today_ms.saturating_sub(DAY_MS));
            current = read(from, today).await;
        }
        let changed = match (&previous, &current) {
            (Some(previous), Some(current)) => basis_changed(previous, basis.today_ms, current),
            _ => true,
        };
        let since_ms = if changed { started } else { basis.since_ms };
        lock(&self.bases).insert(
            instrument.clone(),
            Basis {
                epoch,
                since_ms,
                today_ms: today,
                factors: current,
                pending: None,
            },
        );
        BasisCheck {
            since_ms,
            invalidated: changed,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Series,
        calendar::XTAI,
        session_bars::{BarReceipt, BarValues, aggregate, session_candle},
    };
    use joseph_contracts::{BuyVolumeMethod, FeedState, Source};
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

    /// June 10, 2025, 09:00 Taipei.
    const BEFORE: u64 = 1_749_517_200_000;
    /// June 18, 2025, 09:00 Taipei.
    const AFTER: u64 = 1_750_208_400_000;
    /// November 25, 2026, 09:00 Taipei.
    const NOW: u64 = 1_795_568_400_000;

    /// Manually advanced test clock.
    struct ManualClock(AtomicU64);

    impl Clock for ManualClock {
        /// Returns the manually set time.
        fn now_ms(&self) -> u64 {
            self.0.load(Ordering::SeqCst)
        }
    }

    /// Returns a manual clock set to `now`.
    fn clock(now: u64) -> Arc<ManualClock> {
        Arc::new(ManualClock(AtomicU64::new(now)))
    }

    /// Parses decimal `text`.
    fn dec(text: &str) -> Decimal {
        text.parse().unwrap()
    }

    /// Builds a native 0050 bar at `start` with OHLC `price` and known tape
    /// quantities, at one minute or one day.
    fn bar(start: u64, price: &str, timeframe: Timeframe) -> Candle {
        let series = Series {
            instrument: "twse:etf:0050".parse().unwrap(),
            timeframe,
        };
        let price = dec(price);
        let mut values = BarValues::ohlcv(price, price, price, price, 10.into());
        values.quote_turnover = Some(1_000.into());
        values.trade_count = Some(3);
        let mut candle = session_candle(
            &XTAI,
            &series,
            start,
            values,
            BarReceipt {
                source: Source::new(
                    joseph_contracts::Venue::Twse,
                    joseph_contracts::Transport::Rest,
                ),
                feed_state: FeedState::Live,
                now_ms: NOW,
                is_final: None,
            },
        )
        .unwrap();
        candle.taker_buy_base_volume = Some(4.into());
        candle.taker_buy_method = Some(BuyVolumeMethod::Classified);
        candle
    }

    /// Uses paired provider prices; unity preserves a genuine 75% fall.
    #[test]
    fn daily_evidence_does_not_infer_actions_from_price_jumps() {
        let raw = [
            bar(BEFORE, "100", Timeframe::Day),
            bar(AFTER, "25", Timeframe::Day),
        ];
        let restored = [bar(BEFORE, "25", Timeframe::Day), raw[1].clone()];
        assert_eq!(
            daily_factors(&raw, &restored).unwrap(),
            Factors::from([(BEFORE, dec("0.25")), (AFTER, Decimal::ONE)])
        );
        assert_eq!(
            daily_factors(&raw, &raw).unwrap(),
            Factors::from([(BEFORE, Decimal::ONE), (AFTER, Decimal::ONE)])
        );
        assert_eq!(
            daily_factors(&restored, &raw).unwrap()[&BEFORE],
            Decimal::from(4)
        );
    }

    /// Rejects missing, unrelated, intraday or zero-priced evidence.
    #[test]
    fn daily_evidence_rejects_unrelated_or_missing_observations() {
        let raw = [bar(BEFORE, "100", Timeframe::Day)];
        let mut other_identity = raw[0].clone();
        other_identity.instrument_id = "tpex:stock:6488".parse().unwrap();
        for other in [
            vec![],
            vec![other_identity],
            vec![bar(BEFORE, "100", Timeframe::Minute)],
            vec![bar(BEFORE, "0", Timeframe::Day)],
        ] {
            assert!(matches!(
                daily_factors(&raw, &other),
                Err(MarketError::DataError(_))
            ));
        }
    }

    /// Normalizes before aggregation, keeps the tape and shares one factor
    /// read across concurrent charts.
    #[tokio::test]
    async fn normalization_preserves_tape_and_shares_factor_reads() {
        let normalizer = DailyPriceNormalizer::new(clock(NOW));
        let calls = AtomicUsize::new(0);
        let load = |_: u64, _: u64| {
            calls.fetch_add(1, Ordering::SeqCst);
            async {
                tokio::task::yield_now().await;
                Ok(Factors::from([
                    (BEFORE, dec("0.25")),
                    (AFTER, Decimal::ONE),
                ]))
            }
        };
        let native = vec![
            bar(BEFORE, "100", Timeframe::Minute),
            bar(AFTER, "25.5", Timeframe::Minute),
        ];
        let (one, two) = tokio::join!(
            normalizer.adjust(native.clone(), &XTAI, load, false),
            normalizer.adjust(native.clone(), &XTAI, load, false)
        );
        let (one, two) = (one.unwrap(), two.unwrap());
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(one, two);
        assert_eq!(
            one.iter().map(|bar| bar.close).collect::<Vec<_>>(),
            [dec("25"), dec("25.5")]
        );
        for (original, restored) in native.iter().zip(&one) {
            assert_eq!(restored.base_volume, original.base_volume);
            assert_eq!(restored.quote_turnover, original.quote_turnover);
            assert_eq!(restored.trade_count, original.trade_count);
            assert_eq!(
                restored.taker_buy_base_volume,
                original.taker_buy_base_volume
            );
            assert_eq!(restored.taker_buy_method, original.taker_buy_method);
            assert_eq!(restored.source.to_string(), "twse.rest.adjusted");
        }
        let month = aggregate(&one, &XTAI, Timeframe::Month, NOW, NOW, None).unwrap();
        assert_eq!(month.len(), 1);
        assert_eq!(month[0].high, dec("25.5"));
    }

    /// Divides share volume by the split factor when asked.
    #[tokio::test]
    async fn split_volume_scales_shares_inversely() {
        let normalizer = DailyPriceNormalizer::new(clock(NOW));
        let load = |_: u64, _: u64| async { Ok(Factors::from([(BEFORE, dec("0.25"))])) };
        let adjusted = normalizer
            .adjust(
                vec![bar(BEFORE, "100", Timeframe::Minute)],
                &XTAI,
                load,
                true,
            )
            .await
            .unwrap();
        assert_eq!(adjusted[0].close, Decimal::from(25));
        assert_eq!(adjusted[0].base_volume, Decimal::from(40));
        assert_eq!(adjusted[0].taker_buy_base_volume, Some(Decimal::from(16)));
    }

    /// Derives and applies non-terminating factors with the digits of the
    /// Market service's Python decimal context (28 significant, ties to
    /// even). The expected strings are what Python prints for
    /// `Decimal(4) / Decimal(3)`, `Decimal(7) * factor` and `Decimal(10) /
    /// factor`.
    #[tokio::test]
    async fn factors_round_like_the_python_decimal_context() {
        let raw = [bar(BEFORE, "3", Timeframe::Day)];
        let adjusted = [bar(BEFORE, "4", Timeframe::Day)];
        let factors = daily_factors(&raw, &adjusted).unwrap();
        assert_eq!(
            factors[&BEFORE].to_string(),
            "1.333333333333333333333333333"
        );
        let normalizer = DailyPriceNormalizer::new(clock(NOW));
        let load = |_: u64, _: u64| {
            let factors = factors.clone();
            async move { Ok(factors) }
        };
        let mut minute = bar(BEFORE, "7", Timeframe::Minute);
        minute.base_volume = 10.into();
        let scaled = normalizer
            .adjust(vec![minute], &XTAI, load, true)
            .await
            .unwrap();
        assert_eq!(scaled[0].close.to_string(), "9.333333333333333333333333331");
        assert_eq!(
            scaled[0].base_volume.to_string(),
            "7.500000000000000000000000002"
        );
        let third = daily_factors(
            &[bar(BEFORE, "3", Timeframe::Day)],
            &[bar(BEFORE, "2", Timeframe::Day)],
        )
        .unwrap()[&BEFORE];
        assert_eq!(third.to_string(), "0.6666666666666666666666666667");
        assert_eq!(python_mul(Decimal::from(3), third).to_string(), "2");
        // Rounding `rust_decimal`'s own product to 28 digits misses
        // Python's last digit here: the product must be rounded once.
        let factor = daily_factors(
            &[bar(BEFORE, "263.15", Timeframe::Day)],
            &[bar(BEFORE, "389.77", Timeframe::Day)],
        )
        .unwrap()[&BEFORE];
        assert_eq!(factor.to_string(), "1.481170435113053391601748052");
        assert_eq!(
            python_mul(dec("2819.56"), factor).to_string(),
            "4176.248912027360820824624737"
        );
        assert_eq!(
            python_div(dec("101071365"), factor).unwrap().to_string(),
            "68237498.26756805295430638584"
        );
    }

    /// Keeps native live prices without any daily lookup.
    #[tokio::test]
    async fn current_session_and_empty_bars_require_no_daily_lookup() {
        let normalizer = DailyPriceNormalizer::new(clock(NOW));
        let unexpected = |_: u64, _: u64| async {
            panic!("current-session quotes must not wait for daily bars");
            #[allow(unreachable_code)]
            Ok(Factors::new())
        };
        let current = bar(NOW, "100", Timeframe::Minute);
        let kept = normalizer
            .adjust(vec![current.clone()], &XTAI, unexpected, false)
            .await
            .unwrap();
        assert_eq!(kept, [current]);
        assert!(
            normalizer
                .adjust(Vec::new(), &XTAI, unexpected, false)
                .await
                .unwrap()
                .is_empty()
        );
    }

    /// Reloads new factors after the epoch and never caches an unverifiable date.
    #[tokio::test]
    async fn cache_refreshes_actions_and_rejects_missing_evidence() {
        let clock = clock(NOW);
        let normalizer = DailyPriceNormalizer::new(clock.clone());
        let factor = Mutex::new(dec("0.25"));
        let load = |_: u64, _: u64| {
            let value = *lock(&factor);
            async move { Ok(Factors::from([(BEFORE, value)])) }
        };
        let first = normalizer
            .adjust(
                vec![bar(BEFORE, "100", Timeframe::Minute)],
                &XTAI,
                load,
                false,
            )
            .await;
        assert_eq!(first.unwrap()[0].close, Decimal::from(25));
        *lock(&factor) = dec("0.125");
        clock.0.fetch_add(REFRESH_MS, Ordering::SeqCst);
        let second = normalizer
            .adjust(
                vec![bar(BEFORE, "100", Timeframe::Minute)],
                &XTAI,
                load,
                false,
            )
            .await;
        assert_eq!(second.unwrap()[0].close, dec("12.5"));
        let missing = normalizer
            .adjust(
                vec![bar(AFTER, "100", Timeframe::Minute)],
                &XTAI,
                load,
                false,
            )
            .await;
        assert!(matches!(
            missing,
            Err(MarketError::DataError(
                "missing confirmed daily adjustment factor"
            ))
        ));
    }

    /// Crossing an epoch during a load reloads what the new epoch lacks and
    /// never fails or mixes evidence of two epochs.
    #[tokio::test]
    async fn epoch_change_during_evidence_load_never_fails_or_mixes() {
        let clock = clock(NOW);
        let normalizer = DailyPriceNormalizer::new(clock.clone());
        let loads = Mutex::new(Vec::new());
        let ratios = Mutex::new(Factors::from([(BEFORE, dec("0.25")), (AFTER, dec("0.5"))]));
        let load = |start: u64, end: u64| {
            let mut seen = lock(&loads);
            seen.push((start, end));
            if seen.len() == 2 {
                clock.0.fetch_add(REFRESH_MS, Ordering::SeqCst);
            }
            let window: Factors = lock(&ratios)
                .range(start..end)
                .map(|(s, r)| (*s, *r))
                .collect();
            async move { Ok(window) }
        };
        let first = normalizer
            .adjust(
                vec![bar(BEFORE, "100", Timeframe::Minute)],
                &XTAI,
                load,
                false,
            )
            .await;
        assert_eq!(first.unwrap()[0].close, dec("25.00"));
        lock(&ratios).insert(BEFORE, dec("0.125"));
        let both = normalizer
            .adjust(
                vec![
                    bar(BEFORE, "100", Timeframe::Minute),
                    bar(AFTER, "100", Timeframe::Minute),
                ],
                &XTAI,
                load,
                false,
            )
            .await
            .unwrap();
        assert_eq!(lock(&loads).len(), 3);
        assert_eq!(
            both.iter().map(|bar| bar.close).collect::<Vec<_>>(),
            [dec("12.5"), dec("50")]
        );
    }

    /// Treats the previous session as historical before the open and on weekends.
    #[tokio::test]
    async fn previous_session_adjusts_before_open_and_on_weekends() {
        for (now, day) in [
            (NOW - 3_600_000, NOW - DAY_MS),
            (NOW + 3 * DAY_MS, NOW + 2 * DAY_MS),
        ] {
            let normalizer = DailyPriceNormalizer::new(clock(now));
            let load = move |_: u64, _: u64| async move { Ok(Factors::from([(day, dec("0.25"))])) };
            let adjusted = normalizer
                .adjust(vec![bar(day, "100", Timeframe::Minute)], &XTAI, load, false)
                .await
                .unwrap();
            assert_eq!(adjusted[0].close, Decimal::from(25));
        }
    }

    /// The session that was current at the last check was native then.
    #[test]
    fn newly_historical_session_must_keep_unit_factor() {
        let today = 1_000_000;
        assert!(!basis_changed(
            &Factors::new(),
            today,
            &Factors::from([(today - 10, Decimal::TWO)])
        ));
        assert!(!basis_changed(
            &Factors::new(),
            today,
            &Factors::from([(today, Decimal::ONE)])
        ));
        assert!(basis_changed(
            &Factors::new(),
            today,
            &Factors::from([(today, dec("0.5"))])
        ));
        assert!(basis_changed(
            &Factors::from([(5, Decimal::ONE)]),
            today,
            &Factors::from([(5, dec("0.5"))])
        ));
    }

    /// Builds a basis reader over the shared `factors`, counting reads and
    /// failing while `fail` is set.
    fn reader(
        factors: Arc<Mutex<Factors>>,
        reads: Arc<AtomicUsize>,
        fail: Arc<std::sync::atomic::AtomicBool>,
    ) -> BasisRead {
        Arc::new(move |start, end| {
            reads.fetch_add(1, Ordering::SeqCst);
            let window: Factors = lock(&factors)
                .range(start..end)
                .map(|(s, f)| (*s, *f))
                .collect();
            let failed = fail.load(Ordering::SeqCst);
            Box::pin(async move { (!failed).then_some(window) })
        })
    }

    /// Only a changed factor moves the basis epoch; unchanged factors keep it
    /// across epochs.
    #[tokio::test]
    async fn unchanged_factors_keep_the_basis_across_epochs() {
        let tracker = BasisTracker::new();
        let instrument: Instrument = "nasdaq:stock:AAPL".parse().unwrap();
        let calendar = Some(&*crate::calendar::XNYS);
        let mut now = 1_795_278_000_001;
        let yesterday = today_start(calendar, now) - DAY_MS;
        let factors = Arc::new(Mutex::new(Factors::from([
            (yesterday - DAY_MS, Decimal::ONE),
            (yesterday, Decimal::ONE),
        ])));
        let reads = Arc::new(AtomicUsize::new(0));
        let fail = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let read = reader(factors.clone(), reads.clone(), fail.clone());
        let first = tracker
            .check(&instrument, calendar, now, read.clone())
            .await;
        assert!(first.invalidated);
        assert_eq!(first.since_ms, now / REFRESH_MS * REFRESH_MS);
        tokio::task::yield_now().await;
        assert_eq!(reads.load(Ordering::SeqCst), 1);
        assert_eq!(
            tracker
                .check(&instrument, calendar, now + 1, read.clone())
                .await
                .since_ms,
            first.since_ms
        );
        assert_eq!(reads.load(Ordering::SeqCst), 1);
        now += REFRESH_MS;
        let kept = tracker
            .check(&instrument, calendar, now, read.clone())
            .await;
        assert_eq!(reads.load(Ordering::SeqCst), 2);
        assert_eq!(
            kept,
            BasisCheck {
                since_ms: first.since_ms,
                invalidated: false
            }
        );
        // A split: every earlier factor changes, so the basis moves.
        for factor in lock(&factors).values_mut() {
            *factor = dec("0.25");
        }
        now += REFRESH_MS;
        let rebased = tracker
            .check(&instrument, calendar, now, read.clone())
            .await;
        assert!(rebased.invalidated);
        assert_eq!(rebased.since_ms, now / REFRESH_MS * REFRESH_MS);
        // Without evidence the basis is not trusted.
        fail.store(true, Ordering::SeqCst);
        now += REFRESH_MS;
        let unread = tracker.check(&instrument, calendar, now, read).await;
        assert!(unread.invalidated);
        assert_eq!(unread.since_ms, now / REFRESH_MS * REFRESH_MS);
    }
}
