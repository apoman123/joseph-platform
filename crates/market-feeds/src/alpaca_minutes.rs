// SPDX-License-Identifier: MIT
//! Alpaca live minute and daily bars, ported from the Python service's
//! adapter `_minute_stream` and `_daily_stream` and the tape module
//! `trade_preview`.
//!
//! The multiplexed stream's `b`/`u` messages carry the authoritative XNYS
//! minute bars (Alpaca sends one `b` per minute right after it closes, and
//! `u` revises it after late trades); `t` messages fold trade previews into
//! the current minute's unfinished bar under the sale-condition rules. The
//! minutes are REST-seeded, revised by the stream, and the aggregates of the
//! requested intraday timeframe are rebuilt from them on every event; on a
//! consolidated feed each session's last minute stays open until its closing
//! window has passed and its condition-`6` prints were read (shared cache
//! and budget), then the prints fold into it.
//!
//! The daily stream carries the `d` messages (Alpaca's current New York day
//! bar) and the same trade previews into the day bars, seeded from the REST
//! daily history; weekly and monthly series aggregate the held days into
//! their newest aggregate on every event. A streamed day bar is never
//! final while the stream holds it, and the daily stream proves nothing
//! (Python: "Daily streams prove nothing (their bars are not final while
//! streamed)").
//!
//! Deviations from Python: the Rust `CandleStream` carries no coverage
//! spans, so the Python proof chain (`StreamCoverage`) and the withheld
//! hole spans have no counterpart here — the engine repairs closed bars
//! over REST on (re)connect instead. A malformed stream message is skipped
//! (Python raises). The preview label is `alpaca.trades`: Python's
//! `alpaca.trades.ws` is not a valid contract `Source` label.

use crate::{
    alpaca::{
        self, Alpaca, BarRow, CLOSING_REQUESTS_PER_FETCH, CLOSING_RETRY_MS, DAY_MS, Inner,
        TRADE_PUBLISH_LAG_MS, WS, closing_slot, fold_closing_prints, ny_date, parse_ms, symbol,
        unsettled, with_closing_prints,
    },
    alpaca_stream::{StreamEvent, Subscription},
    alpaca_trades::parse_trade,
    us_trade_bars::{CLOSING_WINDOW_MS, TapeTrade},
};
use futures_util::StreamExt;
use joseph_contracts::{Candle, FeedState, Instrument, Provider, Source, Timeframe, Transport};
use joseph_market_core::{
    CandleStream, MarketError, Series, Span, calendar::XNYS, session_bars::aggregate,
    trades::AggressorSide,
};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};

/// One minute in milliseconds.
const MINUTE_MS: u64 = 60_000;
/// Idle period between live recomputes, as Python's 1 s `_events` ticks.
const TICK: Duration = Duration::from_secs(1);
/// Price-adjustment epoch of the REST seed refresh, as Python's
/// `price_adjustments.REFRESH_MS` (15 minutes).
const REFRESH_MS: u64 = 900_000;
/// Provenance label of trade previews, as Python's `alpaca.trades.ws`; the
/// contract rejects the `.ws` suffix on the trades transport, so previews
/// carry the live trade label.
const PREVIEW_SOURCE: Source = Source::provider(Provider::Alpaca, Transport::Trades);

/// One wakeup of the live minute loop.
enum MinuteEvent {
    /// An event of the stream subscription.
    Stream(StreamEvent),
    /// An idle second.
    Tick,
}

/// One wakeup of the live daily loop.
enum DailyEvent {
    /// An event of the stream subscription.
    Stream(StreamEvent),
    /// An idle second.
    Tick,
}

/// Updates an unfinished session bar from a qualifying live trade, as
/// Python's `tape.trade_preview`.
///
/// Only current-session trades form previews; a trade of an earlier New
/// York day or outside the session returns `previous`, and an out-of-order
/// trade (older than the bar's last event) does not move it. Qualifying
/// trades fold under the sale-condition rules and come back live.
///
/// # Args
///
/// - `payload`: Alpaca trade message with price, size, time and conditions.
/// - `instrument`: exact stock or ETF identifier.
/// - `timeframe`: minute or daily base resolution.
/// - `previous`: existing bar for the trade's bucket, or None.
/// - `now_ms`: receipt time in epoch milliseconds.
///
/// # Returns
///
/// The live unfinished preview, or `previous` unchanged, or None when there
/// is neither a bar nor a price-updating trade.
pub(crate) fn trade_preview(
    payload: &Value,
    instrument: &Instrument,
    timeframe: Timeframe,
    previous: Option<&Candle>,
    now_ms: u64,
) -> Result<Option<Candle>, MarketError> {
    let row: alpaca::TradeRow =
        serde_json::from_value(payload.clone()).map_err(|_| MarketError::Unavailable)?;
    let trade = parse_trade(&row, AggressorSide::Unknown)?;
    if !XNYS.is_open(trade.ts_ms) || ny_date(trade.ts_ms)? != ny_date(now_ms)? {
        return Ok(previous.cloned());
    }
    let Some(start) = XNYS.floor(timeframe, trade.ts_ms) else {
        return Err(MarketError::Unavailable);
    };
    let mut previous = previous;
    if previous.is_some_and(|bar| bar.start_ms != start) {
        previous = None;
    }
    if let Some(bar) = previous
        && bar.event_ts_ms.is_some_and(|event| trade.ts_ms < event)
    {
        return Ok(Some(bar.clone()));
    }
    // The fold primitive applies the tape's sale-condition rules to any
    // ordered prints, including trades inside an unfinished regular bar.
    let series = Series {
        instrument: instrument.clone(),
        timeframe,
    };
    let Some(mut bar) = fold_closing_prints(
        previous,
        &[trade],
        &series,
        start,
        now_ms,
        false,
        PREVIEW_SOURCE,
    )?
    else {
        return Ok(None);
    };
    bar.source = PREVIEW_SOURCE;
    bar.feed_state = FeedState::Live;
    Ok(Some(bar))
}

/// Checks whether a candle differs from the last one emitted, as Python's
/// `tape.changed_candle`.
///
/// Aggregates are rebuilt on every event with a new receipt time, so the
/// receipt time is ignored.
///
/// # Args
///
/// - `previous`: last emitted candle of the bar, if any.
/// - `candle`: new candle.
///
/// # Returns
///
/// True when any value or the finality changed.
pub(crate) fn changed_candle(previous: Option<&Candle>, candle: &Candle) -> bool {
    let Some(previous) = previous else {
        return true;
    };
    let mut previous = previous.clone();
    let mut candle = candle.clone();
    previous.received_at_ms = 0;
    candle.received_at_ms = 0;
    previous != candle
}

/// Closing prints of the sessions a live minute stream holds, as Python's
/// `closing._LiveCloses` (its coverage tracking has no Rust counterpart:
/// the candle stream carries no spans).
///
/// On a consolidated feed every session with a streamed or seeded minute is
/// tracked: its last minute stays open until its closing window has passed
/// and its prints were read (shared cache and budget; an unanswered window
/// is retried after [`CLOSING_RETRY_MS`]). The IEX feed tracks nothing.
struct LiveCloses {
    /// Instrument of the streamed minutes.
    instrument: Instrument,
    /// Whether the feed carries closing crosses.
    enabled: bool,
    /// Feed delay in milliseconds.
    delay: u64,
    /// Tracked session closes.
    closes: BTreeSet<u64>,
    /// Prints read per close.
    prints: BTreeMap<u64, Vec<TapeTrade>>,
    /// Next read attempt per unanswered close.
    retry_at: BTreeMap<u64, u64>,
}

impl LiveCloses {
    /// Returns an empty tracker of `instrument` on `delay`.
    fn new(instrument: Instrument, enabled: bool, delay: u64) -> Self {
        Self {
            instrument,
            enabled,
            delay,
            closes: BTreeSet::new(),
            prints: BTreeMap::new(),
            retry_at: BTreeMap::new(),
        }
    }

    /// Tracks the session of a stored session minute.
    fn note(&mut self, start_ms: u64) {
        if self.enabled
            && let Some(session) = XNYS.session_at_or_before(start_ms)
        {
            self.closes.insert(session.close_ms);
        }
    }

    /// Takes over the sessions and prints of a REST seed.
    fn seed(&mut self, rows: &[Candle], prints: &BTreeMap<u64, Vec<TapeTrade>>, pending: &[u64]) {
        for row in rows {
            self.note(row.start_ms);
        }
        if self.enabled {
            for (close, trades) in prints {
                self.prints.insert(*close, trades.clone());
            }
            self.closes.extend(prints.keys().copied());
            self.closes.extend(pending.iter().copied());
        }
    }

    /// Returns the tracked closes whose prints are not known yet.
    fn pending(&self) -> Vec<u64> {
        self.closes
            .iter()
            .filter(|close| !self.prints.contains_key(close))
            .copied()
            .collect()
    }

    /// Returns the last minutes of sessions awaiting their prints.
    fn holes(&self) -> Vec<Span> {
        self.pending().into_iter().map(closing_slot).collect()
    }

    /// Reads the closing prints of sessions whose window has passed,
    /// retrying the unanswered ones after [`CLOSING_RETRY_MS`].
    async fn learn(&mut self, inner: &Inner, symbol: &str, now_ms: u64) {
        if !self.enabled {
            return;
        }
        let horizon = now_ms.saturating_sub(self.delay + CLOSING_WINDOW_MS + TRADE_PUBLISH_LAG_MS);
        let due: Vec<u64> = self
            .pending()
            .into_iter()
            .filter(|close| {
                *close <= horizon && self.retry_at.get(close).copied().unwrap_or(0) <= now_ms
            })
            .collect();
        if due.is_empty() {
            return;
        }
        let known = inner
            .closing_prints(symbol, &due, CLOSING_REQUESTS_PER_FETCH)
            .await;
        for (close, trades) in known {
            self.prints.insert(close, trades);
        }
        for close in due {
            if !self.prints.contains_key(&close) {
                self.retry_at.insert(close, now_ms + CLOSING_RETRY_MS);
            }
        }
    }

    /// Folds the known prints into the streamed minutes `bars`, leaving the
    /// pending sessions' last minutes open.
    async fn fold(
        &mut self,
        inner: &Inner,
        bars: &[Candle],
        now_ms: u64,
    ) -> Result<Vec<Candle>, MarketError> {
        let adjusted = inner
            .adjusted_closing_prices(&self.instrument, &self.prints)
            .await?;
        let series = Series {
            instrument: self.instrument.clone(),
            timeframe: Timeframe::Minute,
        };
        with_closing_prints(
            bars.to_vec(),
            &series,
            &adjusted,
            &self.pending(),
            now_ms,
            now_ms.saturating_sub(self.delay),
            WS,
        )
    }

    /// Forgets sessions that closed before `cutoff_ms`.
    fn prune(&mut self, cutoff_ms: u64) {
        self.closes.retain(|close| *close >= cutoff_ms);
        self.prints.retain(|close, _| *close >= cutoff_ms);
        self.retry_at.retain(|close, _| *close >= cutoff_ms);
    }
}

/// The streamed minute state of one live stream, as Python's
/// `_minute_stream` locals.
struct MinuteState {
    /// Minute bars by start.
    bars: BTreeMap<u64, Candle>,
    /// Starts of bars that are trade previews (never final).
    previews: BTreeSet<u64>,
    /// Last emitted candle per start.
    emitted: BTreeMap<u64, Candle>,
    /// Closing prints of the sessions held.
    closes: LiveCloses,
    /// Price-adjustment epoch of the current seed.
    seed_epoch: Option<u64>,
}

/// Recomputes the current aggregates of `state`, as Python's `current`:
/// the minutes with the known closing prints folded, previews non-final,
/// aggregated to `timeframe` when it is not the minute, and diffed against
/// the last emitted candles.
///
/// # Args
///
/// - `state`: streamed minute state.
/// - `inner`: shared Alpaca state.
/// - `timeframe`: requested intraday resolution.
/// - `delay`: feed delay in milliseconds.
/// - `now_ms`: receipt time in epoch milliseconds.
///
/// # Returns
///
/// The changed aggregates, ascending.
async fn current(
    state: &mut MinuteState,
    inner: &Inner,
    timeframe: Timeframe,
    delay: u64,
    now_ms: u64,
) -> Result<Vec<Candle>, MarketError> {
    let minutes: Vec<Candle> = state.bars.values().cloned().collect();
    let mut rows = state.closes.fold(inner, &minutes, now_ms).await?;
    for bar in &mut rows {
        if state.previews.contains(&bar.start_ms) {
            bar.is_final = false;
        }
    }
    if timeframe != Timeframe::Minute {
        let covered_to = now_ms.saturating_sub(delay + alpaca::BAR_SETTLE_MS);
        let holes = state.closes.holes();
        rows = unsettled(
            aggregate(&rows, &XNYS, timeframe, now_ms, covered_to, None)?,
            &holes,
        );
    }
    let mut changed = Vec::new();
    for bar in rows {
        if changed_candle(state.emitted.get(&bar.start_ms), &bar) {
            state.emitted.insert(bar.start_ms, bar.clone());
            changed.push(bar);
        }
    }
    Ok(changed)
}

/// Streams the live minute bars of `series` over the multiplexed Alpaca
/// connection, as Python's adapter `_minute_stream`.
///
/// The minutes are seeded from REST and revised by the `b`/`u` messages;
/// trades of the current minute fold into previews; a reconnect or a new
/// price-adjustment epoch re-seeds; and on a consolidated feed the session's
/// last minute folds its closing prints once they were read. Bars carry the
/// split-adjusted basis of the REST history.
///
/// # Args
///
/// - `alpaca`: the venue adapter.
/// - `series`: intraday series of one instrument.
///
/// # Returns
///
/// The live candle stream, ending with its error when the venue is down.
pub(crate) fn minute_stream(alpaca: &Alpaca, series: Series) -> CandleStream {
    let inner = alpaca.inner.clone();
    Box::pin(async_stream::stream! {
        let symbol = match symbol(&series.instrument) {
            Ok(symbol) => symbol.to_owned(),
            Err(err) => {
                yield Err(err);
                return;
            }
        };
        let instrument = series.instrument.clone();
        let timeframe = series.timeframe;
        let delay = inner.config.feed.delay_ms();
        let stream = match inner.stream() {
            Ok(stream) => stream,
            Err(err) => {
                yield Err(err);
                return;
            }
        };
        let mut subscription: Subscription =
            stream.subscribe(&symbol, &["bars", "updatedBars", "statuses", "trades"]);
        let mut state = MinuteState {
            bars: BTreeMap::new(),
            previews: BTreeSet::new(),
            emitted: BTreeMap::new(),
            closes: LiveCloses::new(instrument.clone(), inner.config.feed.closing_prints(), delay),
            seed_epoch: None,
        };
        loop {
            // The subscription's events plus 1 s idle ticks, as Python's
            // `_events` timeouts; the first tick follows the first second.
            let event = tokio::select! {
                received = subscription.events().next() => match received {
                    Some(event) => MinuteEvent::Stream(event),
                    None => return,
                },
                _ = tokio::time::sleep(TICK) => MinuteEvent::Tick,
            };
            let now = inner.clock.now_ms();
            let mut message = None;
            match event {
                MinuteEvent::Stream(StreamEvent::Reset(_)) => {
                    // A reconnect may have lost minutes: re-seed below.
                    state.seed_epoch = None;
                }
                MinuteEvent::Stream(StreamEvent::Error(err)) => {
                    yield Err(err);
                    return;
                }
                MinuteEvent::Stream(StreamEvent::Msg(payload)) => message = Some(payload),
                MinuteEvent::Stream(StreamEvent::Frame(_)) | MinuteEvent::Tick => {}
            }
            // REST seeds refresh every price-adjustment epoch and after a
            // reconnect, so cached constituents never cross a
            // corporate-action basis.
            let epoch = now / REFRESH_MS;
            if state.seed_epoch != Some(epoch) {
                let Some(start) = XNYS.floor(timeframe, now.saturating_sub(delay)) else {
                    yield Err(MarketError::Unavailable);
                    return;
                };
                let fetched = match inner.minutes(&instrument, start, now).await {
                    Ok(fetched) => fetched,
                    Err(err) => {
                        yield Err(err);
                        return;
                    }
                };
                state.bars = fetched
                    .rows
                    .iter()
                    .map(|bar| (bar.start_ms, bar.clone()))
                    .collect();
                state.previews.clear();
                state.closes = LiveCloses::new(
                    instrument.clone(),
                    inner.config.feed.closing_prints(),
                    delay,
                );
                state.closes.seed(&fetched.rows, &fetched.prints, &fetched.pending);
                state.seed_epoch = Some(epoch);
            }
            if let Some(payload) = message {
                let kind = payload.get("T").and_then(Value::as_str).unwrap_or("");
                if matches!(kind, "b" | "u") {
                    let row: BarRow = match serde_json::from_value(payload.clone()) {
                        Ok(row) => row,
                        // A malformed message proves nothing; skip it.
                        Err(_) => continue,
                    };
                    let settled = now.saturating_add(MINUTE_MS);
                    let update = match alpaca::Inner::minute_bar(&instrument, &row, now, settled, WS) {
                        Ok(update) => update,
                        Err(err) => {
                            yield Err(err);
                            return;
                        }
                    };
                    if let Some(update) = update {
                        // Streamed bars are raw; the REST history is
                        // split-adjusted.
                        let adjusted = match inner.normalizer.adjust(
                            vec![update],
                            &XNYS,
                            |start, end| inner.daily_price_factors(&instrument, start, end),
                            true,
                        ).await {
                            Ok(adjusted) => adjusted,
                            Err(err) => {
                                yield Err(err);
                                return;
                            }
                        };
                        if let Some(update) = adjusted.into_iter().next() {
                            let start = update.start_ms;
                            state.bars.insert(start, update);
                            state.previews.remove(&start);
                            state.closes.note(start);
                        }
                    }
                } else if kind == "t" {
                    let Some(stamp) = payload.get("t").and_then(Value::as_str) else {
                        continue;
                    };
                    let Ok(ts) = parse_ms(stamp) else {
                        continue;
                    };
                    if XNYS.is_open(ts) {
                        let current_minute = XNYS
                            .floor(Timeframe::Minute, now.saturating_sub(delay));
                        if current_minute.is_some_and(|minute| {
                            XNYS.floor(Timeframe::Minute, ts).is_some_and(|start| start == minute)
                        }) {
                            let start = XNYS.floor(Timeframe::Minute, ts).unwrap_or(0);
                            let preview = match trade_preview(
                                &payload,
                                &instrument,
                                Timeframe::Minute,
                                state.bars.get(&start),
                                now,
                            ) {
                                Ok(preview) => preview,
                                Err(err) => {
                                    yield Err(err);
                                    return;
                                }
                            };
                            if let Some(preview) = preview {
                                state.bars.insert(start, preview);
                                state.previews.insert(start);
                            }
                        }
                    }
                }
            }
            state.closes.learn(&inner, &symbol, now).await;
            let changed = match current(&mut state, &inner, timeframe, delay, now).await {
                Ok(changed) => changed,
                Err(err) => {
                    yield Err(err);
                    return;
                }
            };
            for candle in changed {
                yield Ok(candle);
            }
            // Forget minutes and sessions far behind the window.
            let cutoff = now.saturating_sub(
                2 * timeframe.duration_ms().unwrap_or(DAY_MS) + DAY_MS,
            );
            state.bars.retain(|start, _| *start >= cutoff);
            state.previews.retain(|start| *start >= cutoff);
            state.emitted.retain(|start, _| *start >= cutoff);
            state.closes.prune(cutoff);
        }
    })
}

/// Streams the live daily bars of `series` over the multiplexed Alpaca
/// connection, as Python's adapter `_daily_stream`.
///
/// The days are seeded from the REST daily history of the current period
/// and revised by the `d` messages and the trade previews of the current
/// New York day; weekly and monthly series aggregate the held days into
/// their newest aggregate on every event. A reconnect or a new
/// price-adjustment epoch re-seeds, keeping the current day's native
/// previews; a streamed day bar is never final while the stream holds it,
/// and the stream proves nothing (its bars are not final while streamed).
///
/// # Args
///
/// - `alpaca`: the venue adapter.
/// - `series`: day, week or month series of one instrument.
///
/// # Returns
///
/// The live candle stream, ending with its error when the venue is down.
pub(crate) fn daily_stream(alpaca: &Alpaca, series: Series) -> CandleStream {
    let inner = alpaca.inner.clone();
    Box::pin(async_stream::stream! {
        let symbol = match symbol(&series.instrument) {
            Ok(symbol) => symbol.to_owned(),
            Err(err) => {
                yield Err(err);
                return;
            }
        };
        let instrument = series.instrument.clone();
        let timeframe = series.timeframe;
        let delay = inner.config.feed.delay_ms();
        let stream = match inner.stream() {
            Ok(stream) => stream,
            Err(err) => {
                yield Err(err);
                return;
            }
        };
        let mut subscription: Subscription =
            stream.subscribe(&symbol, &["dailyBars", "statuses", "trades"]);
        let mut days: BTreeMap<u64, Candle> = BTreeMap::new();
        let mut last: Option<Candle> = None;
        let mut seed_epoch: Option<u64> = None;
        loop {
            // The subscription's events plus 1 s idle ticks, as Python's
            // `_events` timeouts; the first tick follows the first second.
            let event = tokio::select! {
                received = subscription.events().next() => match received {
                    Some(event) => DailyEvent::Stream(event),
                    None => return,
                },
                _ = tokio::time::sleep(TICK) => DailyEvent::Tick,
            };
            let now = inner.clock.now_ms();
            let mut message = None;
            match event {
                DailyEvent::Stream(StreamEvent::Reset(_)) => {
                    // A reconnect may have lost daily bars: re-seed below.
                    seed_epoch = None;
                }
                DailyEvent::Stream(StreamEvent::Error(err)) => {
                    yield Err(err);
                    return;
                }
                DailyEvent::Stream(StreamEvent::Msg(payload)) => message = Some(payload),
                DailyEvent::Stream(StreamEvent::Frame(_)) | DailyEvent::Tick => {}
            }
            // REST seeds refresh every price-adjustment epoch and after a
            // reconnect, so cached constituents never cross a
            // corporate-action basis; the current day's native previews
            // survive the refresh.
            let epoch = now / REFRESH_MS;
            if seed_epoch != Some(epoch) {
                let Some(start) = XNYS.floor(timeframe, now) else {
                    yield Err(MarketError::Unavailable);
                    return;
                };
                let fetched = match inner.days(&instrument, start, now.saturating_add(1)).await {
                    Ok(fetched) => fetched,
                    Err(err) => {
                        yield Err(err);
                        return;
                    }
                };
                let today = match ny_date(now) {
                    Ok(today) => today,
                    Err(err) => {
                        yield Err(err);
                        return;
                    }
                };
                let current_day: BTreeMap<u64, Candle> = days
                    .into_iter()
                    .filter(|(start, bar)| {
                        ny_date(*start).is_ok_and(|day| day == today) && !bar.is_final
                    })
                    .collect();
                days = fetched.rows.into_iter().map(|bar| (bar.start_ms, bar)).collect();
                days.extend(current_day);
                seed_epoch = Some(epoch);
            }
            if let Some(payload) = message {
                let kind = payload.get("T").and_then(Value::as_str).unwrap_or("");
                if kind == "d" {
                    let row: BarRow = match serde_json::from_value(payload.clone()) {
                        Ok(row) => row,
                        // A malformed message proves nothing; skip it.
                        Err(_) => continue,
                    };
                    let update = match Inner::daily_bar(&instrument, &row, now, delay, WS) {
                        Ok(update) => update,
                        Err(err) => {
                            yield Err(err);
                            return;
                        }
                    };
                    if let Some(update) = update {
                        // Streamed bars are raw; the REST history is
                        // split-adjusted.
                        let adjusted = match inner.normalizer.adjust(
                            vec![update],
                            &XNYS,
                            |start, end| inner.daily_price_factors(&instrument, start, end),
                            true,
                        ).await {
                            Ok(adjusted) => adjusted,
                            Err(err) => {
                                yield Err(err);
                                return;
                            }
                        };
                        if let Some(update) = adjusted.into_iter().next() {
                            let start = update.start_ms;
                            // A streamed day bar stays open while the
                            // stream holds it.
                            days.insert(start, Candle { is_final: false, ..update });
                        }
                    }
                } else if kind == "t" {
                    let Some(stamp) = payload.get("t").and_then(Value::as_str) else {
                        continue;
                    };
                    let Ok(ts) = parse_ms(stamp) else {
                        continue;
                    };
                    if XNYS.is_open(ts) {
                        let Some(start) = XNYS.floor(Timeframe::Day, ts) else {
                            continue;
                        };
                        let preview = match trade_preview(
                            &payload,
                            &instrument,
                            Timeframe::Day,
                            days.get(&start),
                            now,
                        ) {
                            Ok(preview) => preview,
                            Err(err) => {
                                yield Err(err);
                                return;
                            }
                        };
                        if let Some(preview) = preview {
                            days.insert(start, preview);
                        }
                    }
                }
            }
            if days.is_empty() {
                continue;
            }
            let newest = if timeframe == Timeframe::Day {
                days.values().next_back().cloned()
            } else {
                let covered_to = days
                    .values()
                    .filter(|bar| bar.is_final)
                    .map(|bar| bar.end_ms)
                    .max()
                    .unwrap_or(0);
                let bars: Vec<Candle> = days.values().cloned().collect();
                match aggregate(&bars, &XNYS, timeframe, now, covered_to, None) {
                    Ok(aggregated) => aggregated.into_iter().next_back(),
                    Err(err) => {
                        yield Err(err);
                        return;
                    }
                }
            };
            let Some(newest) = newest else {
                continue;
            };
            if changed_candle(last.as_ref(), &newest) {
                last = Some(newest.clone());
                yield Ok(newest);
            }
        }
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        alpaca::{Alpaca, AlpacaConfig, AlpacaEndpoints, Feed, Inner, WS, lock, rfc3339},
        credentials::Secret,
    };
    use axum::{
        Json, Router,
        extract::{Path, Query, State},
        routing::get,
    };
    use futures_util::SinkExt;
    use joseph_market_core::Clock;
    use rust_decimal::Decimal;
    use serde_json::json;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::{
        collections::HashMap,
        sync::{Arc, Mutex},
    };
    use tokio::net::TcpListener;
    use tokio_tungstenite::{accept_async, tungstenite::Message};

    /// Manually advanced UTC clock.
    struct ManualClock(AtomicU64);

    impl Clock for ManualClock {
        /// Returns the manually set time.
        fn now_ms(&self) -> u64 {
            self.0.load(Ordering::SeqCst)
        }
    }

    /// The mock REST state: minute bars, daily bars and trades per symbol.
    #[derive(Default)]
    struct Api {
        /// 1Min bars per symbol.
        minutes: Mutex<HashMap<String, Vec<Value>>>,
        /// 1Day bars per symbol.
        days: Mutex<HashMap<String, Vec<Value>>>,
        /// Trades per symbol.
        trades: Mutex<HashMap<String, Vec<Value>>>,
    }

    /// Parses an Alpaca `start`/`end` parameter: RFC 3339 or a New York date.
    fn instant(text: &str) -> u64 {
        if text.len() == 10 {
            let noon = format!("{text}T12:00:00Z");
            return XNYS.local_midnight(parse_ms(&noon).unwrap()).unwrap();
        }
        parse_ms(text).unwrap()
    }

    /// Serves the rows of `kind` for `symbol` inside the inclusive window.
    async fn serve(
        State(api): State<Arc<Api>>,
        Path((symbol, kind)): Path<(String, String)>,
        Query(params): Query<HashMap<String, String>>,
    ) -> Json<Value> {
        let source = match (kind.as_str(), params.get("timeframe").map(String::as_str)) {
            ("bars", Some("1Day")) => &api.days,
            ("trades", _) => &api.trades,
            _ => &api.minutes,
        };
        let (first, last) = (instant(&params["start"]), instant(&params["end"]));
        let rows: Vec<Value> = lock(source)
            .get(&symbol)
            .into_iter()
            .flatten()
            .filter(|row| {
                let stamp = parse_ms(row["t"].as_str().unwrap()).unwrap();
                first <= stamp && stamp <= last
            })
            .cloned()
            .collect();
        let mut body = serde_json::Map::new();
        body.insert(kind, Value::Array(rows));
        body.insert("next_page_token".into(), Value::Null);
        Json(Value::Object(body))
    }

    /// Starts the mock REST endpoints and returns their origin.
    async fn start_rest() -> (Arc<Api>, String) {
        let api = Arc::new(Api::default());
        let app = Router::new()
            .route("/v2/stocks/{symbol}/{kind}", get(serve))
            .with_state(api.clone());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (api, origin)
    }

    /// One scripted stream connection: frames sent after the subscribe.
    struct Script {
        /// Message-array frames, in order.
        frames: Vec<Value>,
        /// True: the venue drops the connection after the frames.
        drop_after: bool,
    }

    /// Starts the mock stream server, one script per connection.
    async fn start_ws(scripts: Vec<Script>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}", listener.local_addr().unwrap());
        let scripts = Arc::new(Mutex::new(scripts));
        tokio::spawn(async move {
            while let Ok((tcp, _)) = listener.accept().await {
                let scripts = scripts.clone();
                tokio::spawn(async move {
                    let script = lock(&scripts).remove(0);
                    let Ok(socket) = accept_async(tcp).await else {
                        return;
                    };
                    let mut socket = socket;
                    // Authenticate, then read the subscribe.
                    while let Some(Ok(Message::Text(text))) = socket.next().await {
                        let action = serde_json::from_str::<Value>(&text).ok().and_then(|value| {
                            value
                                .get("action")
                                .and_then(Value::as_str)
                                .map(str::to_owned)
                        });
                        if action.as_deref() == Some("auth") {
                            let _ = socket
                                .send(Message::text(
                                    json!([{"T": "success", "msg": "authenticated"}]).to_string(),
                                ))
                                .await;
                            break;
                        }
                    }
                    let _ = socket.next().await;
                    for frame in &script.frames {
                        tokio::time::sleep(Duration::from_millis(5)).await;
                        if socket.send(Message::text(frame.to_string())).await.is_err() {
                            return;
                        }
                    }
                    if !script.drop_after {
                        while socket.next().await.is_some() {}
                    }
                });
            }
        });
        url
    }

    /// Returns a configured config on `feed`.
    fn config(feed: Feed) -> AlpacaConfig {
        AlpacaConfig {
            key_id: Some(Secret::Value("kid".into())),
            secret_key: Some(Secret::Value("sek".into())),
            feed,
            seconds_history_ms: crate::alpaca_trades::SECONDS_HISTORY_MS,
        }
    }

    /// Builds the `id` series at `timeframe`.
    fn series(id: &str, timeframe: Timeframe) -> Series {
        Series {
            instrument: id.parse().unwrap(),
            timeframe,
        }
    }

    /// Parses decimal `text`.
    fn dec(text: &str) -> Decimal {
        text.parse().unwrap()
    }

    /// Waits for the next candle of `stream`, within 5 s.
    async fn next_candle(stream: &mut CandleStream) -> Candle {
        tokio::time::timeout(Duration::from_secs(5), stream.next())
            .await
            .expect("no candle within 5 s")
            .expect("the stream ended")
            .expect("the candle failed")
    }

    /// Live trades update unfinished prices with sale-condition rules, as
    /// the Python vector does.
    #[test]
    fn trade_previews_update_close_before_the_minute_bar() {
        let day = XNYS.session("2026-11-20".parse().unwrap()).unwrap();
        let now = day.open_ms + 7 * MINUTE_MS + 30_000;
        let aapl: Instrument = "nasdaq:stock:AAPL".parse().unwrap();
        let payload = |index: u64, price: Value, ts: u64, conditions: Value| {
            json!({
                "i": index, "x": "V", "p": price, "s": 10,
                "c": conditions, "z": "C", "t": rfc3339(ts).unwrap(),
            })
        };
        let first = trade_preview(
            &payload(1, json!(201), now, json!(["@"])),
            &aapl,
            Timeframe::Minute,
            None,
            now,
        )
        .unwrap()
        .unwrap();
        assert_eq!(first.close, dec("201"));
        assert!(!first.is_final);
        assert_eq!(first.source.to_string(), "alpaca.trades");
        let second = trade_preview(
            &payload(2, json!(202), now + 1, json!(["@"])),
            &aapl,
            Timeframe::Minute,
            Some(&first),
            now + 1,
        )
        .unwrap()
        .unwrap();
        assert_eq!(second.close, dec("202"));
        let oddlot = trade_preview(
            &payload(3, json!(999), now + 2, json!(["I"])),
            &aapl,
            Timeframe::Minute,
            Some(&second),
            now + 2,
        )
        .unwrap()
        .unwrap();
        assert_eq!(oddlot.close, dec("202"));
        assert_eq!(oddlot.base_volume, Decimal::from(30));
    }

    /// Re-built aggregates with equal values are not re-emitted.
    #[test]
    fn changed_candle_ignores_receipt_time() {
        let day = XNYS.session("2026-11-20".parse().unwrap()).unwrap();
        let aapl: Instrument = "nasdaq:stock:AAPL".parse().unwrap();
        let row = json!({
            "o": 1, "h": 2, "l": 1, "c": 2, "v": 5, "n": 1,
            "t": rfc3339(day.open_ms).unwrap(),
        });
        let moved_row = json!({
            "o": 1, "h": 2, "l": 1, "c": 1.5, "v": 5, "n": 1,
            "t": rfc3339(day.open_ms).unwrap(),
        });
        let bar: BarRow = serde_json::from_value(row).unwrap();
        let moved: BarRow = serde_json::from_value(moved_row).unwrap();
        let first = Inner::minute_bar(&aapl, &bar, 1, 0, WS).unwrap().unwrap();
        let again = Inner::minute_bar(&aapl, &bar, 2, 0, WS).unwrap().unwrap();
        let moved = Inner::minute_bar(&aapl, &moved, 3, 0, WS).unwrap().unwrap();
        assert!(changed_candle(None, &first));
        assert!(!changed_candle(Some(&first), &again));
        assert!(changed_candle(Some(&first), &moved));
    }

    /// The stream seeds the minute from REST, revises it on `b`, previews
    /// the trade and re-seeds after a reconnect.
    #[tokio::test]
    async fn minute_stream_seeds_revises_previews_and_reseeds() {
        let day = XNYS.session("2026-11-20".parse().unwrap()).unwrap();
        let now = day.open_ms + 7 * MINUTE_MS + 30_000;
        let minute = XNYS.floor(Timeframe::Minute, now).unwrap();
        let (api, origin) = start_rest().await;
        lock(&api.minutes).insert(
            "AAPL".into(),
            vec![json!({
                "t": rfc3339(minute).unwrap(), "o": 100, "h": 101, "l": 99,
                "c": 100, "v": 1000, "n": 10,
            })],
        );
        let ws = start_ws(vec![
            Script {
                frames: vec![
                    json!([{"T": "b", "S": "AAPL", "t": rfc3339(minute).unwrap(),
                            "o": 100.5, "h": 101.5, "l": 100.4, "c": 100.9, "v": 2000, "n": 20}]),
                    json!([{"T": "t", "S": "AAPL", "c": ["@"], "i": 10, "p": 201.5, "s": 50,
                            "t": rfc3339(minute + 10_000).unwrap(), "x": "V", "z": "C"}]),
                ],
                drop_after: true,
            },
            Script {
                frames: vec![
                    json!([{"T": "b", "S": "AAPL", "t": rfc3339(minute).unwrap(),
                                     "o": 100.4, "h": 101.6, "l": 100.3, "c": 100.95,
                                     "v": 2500, "n": 25}]),
                ],
                drop_after: false,
            },
        ])
        .await;
        let clock = Arc::new(ManualClock(AtomicU64::new(now)));
        let alpaca = Alpaca::new(
            AlpacaEndpoints {
                data: origin,
                stream: Some(ws),
            },
            config(Feed::Sip),
            clock,
        )
        .unwrap();
        let mut stream = minute_stream(&alpaca, series("nasdaq:stock:AAPL", Timeframe::Minute));
        let first = next_candle(&mut stream).await;
        assert_eq!((first.close, first.is_final), (dec("100.9"), true));
        assert_eq!(first.source.to_string(), "alpaca.ws");
        let second = next_candle(&mut stream).await;
        assert_eq!((second.close, second.is_final), (dec("201.5"), false));
        assert_eq!(second.source.to_string(), "alpaca.trades");
        assert_eq!(second.base_volume, Decimal::from(2050));
        // The reconnect re-seeds the minute from REST.
        let third = next_candle(&mut stream).await;
        assert_eq!((third.close, third.is_final), (dec("100"), false));
        assert_eq!(third.source.to_string(), "alpaca.rest");
        let fourth = next_candle(&mut stream).await;
        assert_eq!((fourth.close, fourth.is_final), (dec("100.95"), true));
        assert_eq!(fourth.base_volume, Decimal::from(2500));
        drop(stream);
    }

    /// The session's last minute folds its closing print once the window
    /// passed and the prints were read.
    #[tokio::test]
    async fn minute_stream_folds_the_closing_print() {
        let day = XNYS.session("2026-11-20".parse().unwrap()).unwrap();
        let close = day.close_ms;
        let now = close + 120_000;
        let (api, origin) = start_rest().await;
        lock(&api.trades).insert(
            "AAPL".into(),
            vec![json!({
                "c": ["@", "6"], "i": 1, "p": 231.1, "s": 1000,
                "t": rfc3339(close + 350).unwrap(), "x": "Q", "z": "C",
            })],
        );
        let ws = start_ws(vec![Script {
            frames: vec![json!([{"T": "b", "S": "AAPL",
                                 "t": rfc3339(close - MINUTE_MS).unwrap(),
                                 "o": 230, "h": 230.5, "l": 229.9, "c": 230.2,
                                 "v": 5000, "n": 40}])],
            drop_after: false,
        }])
        .await;
        let clock = Arc::new(ManualClock(AtomicU64::new(now)));
        let alpaca = Alpaca::new(
            AlpacaEndpoints {
                data: origin,
                stream: Some(ws),
            },
            config(Feed::Sip),
            clock,
        )
        .unwrap();
        let mut stream = minute_stream(&alpaca, series("nasdaq:stock:AAPL", Timeframe::Minute));
        let folded = next_candle(&mut stream).await;
        assert_eq!(folded.start_ms, close - MINUTE_MS);
        assert_eq!(folded.close, dec("231.1"));
        assert_eq!(folded.high, dec("231.1"));
        assert_eq!(folded.base_volume, Decimal::from(6000));
        assert_eq!(folded.trade_count, Some(41));
        assert!(folded.is_final);
        assert_eq!(folded.source.to_string(), "alpaca.ws");
        drop(stream);
    }

    /// Gives AAPL one daily bar of the session on 2026-11-20 and returns its
    /// New York midnight stamp.
    fn daily_fixture(api: &Api, day: &joseph_market_core::calendar::Session) -> u64 {
        let midnight = XNYS.local_midnight(day.open_ms).unwrap();
        lock(&api.days).insert(
            "AAPL".into(),
            vec![json!({
                "t": rfc3339(midnight).unwrap(), "o": 100, "h": 101, "l": 99,
                "c": 100.5, "v": 1100, "n": 2,
            })],
        );
        midnight
    }

    /// The daily stream seeds the day from REST and revises it with the
    /// trade preview, as the Python vector does.
    #[tokio::test]
    async fn daily_stream_seeds_then_previews() {
        let day = XNYS.session("2026-11-20".parse().unwrap()).unwrap();
        let now = day.open_ms + 7 * MINUTE_MS + 30_000;
        let (api, origin) = start_rest().await;
        daily_fixture(&api, &day);
        let ws = start_ws(vec![Script {
            frames: vec![
                // A control frame proves the link and triggers the seed.
                json!([{"T": "subscription", "trades": ["AAPL"]}]),
                json!([{"T": "t", "S": "AAPL", "c": ["@"], "i": 10, "p": 101.5, "s": 500,
                        "t": rfc3339(day.open_ms + 12).unwrap(), "x": "V", "z": "C"}]),
            ],
            drop_after: false,
        }])
        .await;
        let clock = Arc::new(ManualClock(AtomicU64::new(now)));
        let alpaca = Alpaca::new(
            AlpacaEndpoints {
                data: origin,
                stream: Some(ws),
            },
            config(Feed::Sip),
            clock,
        )
        .unwrap();
        let mut stream = daily_stream(&alpaca, series("nasdaq:stock:AAPL", Timeframe::Day));
        let seeded = next_candle(&mut stream).await;
        assert_eq!(seeded.start_ms, day.open_ms);
        assert_eq!(seeded.close, dec("100.5"));
        assert!(!seeded.is_final);
        assert_eq!(seeded.source.to_string(), "alpaca.rest");
        let preview = next_candle(&mut stream).await;
        assert_eq!(preview.start_ms, day.open_ms);
        assert_eq!(preview.close, dec("101.5"));
        assert_eq!(preview.high, dec("101.5"));
        assert_eq!(preview.base_volume, Decimal::from(1600));
        assert!(!preview.is_final);
        assert_eq!(preview.source.to_string(), "alpaca.trades");
        drop(stream);
    }

    /// A weekly series aggregates the held days into their newest, open
    /// aggregate, as Python's daily stream does.
    #[tokio::test]
    async fn daily_stream_aggregates_the_week() {
        let day = XNYS.session("2026-11-20".parse().unwrap()).unwrap();
        let now = day.open_ms + 7 * MINUTE_MS + 30_000;
        let week_start = XNYS.floor(Timeframe::Week, day.open_ms).unwrap();
        let (api, origin) = start_rest().await;
        daily_fixture(&api, &day);
        let ws = start_ws(vec![Script {
            frames: vec![
                json!([{"T": "subscription", "trades": ["AAPL"]}]),
                json!([{"T": "t", "S": "AAPL", "c": ["@"], "i": 10, "p": 101.5, "s": 500,
                        "t": rfc3339(day.open_ms + 12).unwrap(), "x": "V", "z": "C"}]),
            ],
            drop_after: false,
        }])
        .await;
        let clock = Arc::new(ManualClock(AtomicU64::new(now)));
        let alpaca = Alpaca::new(
            AlpacaEndpoints {
                data: origin,
                stream: Some(ws),
            },
            config(Feed::Sip),
            clock,
        )
        .unwrap();
        let mut stream = daily_stream(&alpaca, series("nasdaq:stock:AAPL", Timeframe::Week));
        let week = next_candle(&mut stream).await;
        assert_eq!(week.timeframe, Timeframe::Week);
        assert_eq!(week.start_ms, week_start);
        assert_eq!(week.close, dec("100.5"));
        assert!(!week.is_final);
        let revised = next_candle(&mut stream).await;
        assert_eq!(revised.close, dec("101.5"));
        assert!(!revised.is_final);
        drop(stream);
    }

    /// A reconnect re-seeds the days but keeps the current day's preview;
    /// the `d` message then revises the streamed day.
    #[tokio::test]
    async fn daily_stream_reseed_keeps_the_current_day_preview() {
        let day = XNYS.session("2026-11-20".parse().unwrap()).unwrap();
        let now = day.open_ms + 7 * MINUTE_MS + 30_000;
        let midnight = XNYS.local_midnight(day.open_ms).unwrap();
        let (api, origin) = start_rest().await;
        daily_fixture(&api, &day);
        let ws = start_ws(vec![
            Script {
                frames: vec![
                    json!([{"T": "t", "S": "AAPL", "c": ["@"], "i": 10, "p": 101.5,
                                     "s": 500, "t": rfc3339(day.open_ms + 12).unwrap(),
                                     "x": "V", "z": "C"}]),
                ],
                drop_after: true,
            },
            Script {
                frames: vec![
                    json!([{"T": "d", "S": "AAPL", "t": rfc3339(midnight).unwrap(),
                                     "o": 100, "h": 102, "l": 99, "c": 101.8,
                                     "v": 1500, "n": 5}]),
                ],
                drop_after: false,
            },
        ])
        .await;
        let clock = Arc::new(ManualClock(AtomicU64::new(now)));
        let alpaca = Alpaca::new(
            AlpacaEndpoints {
                data: origin,
                stream: Some(ws),
            },
            config(Feed::Sip),
            clock,
        )
        .unwrap();
        let mut stream = daily_stream(&alpaca, series("nasdaq:stock:AAPL", Timeframe::Day));
        let preview = next_candle(&mut stream).await;
        assert_eq!(preview.close, dec("101.5"));
        assert_eq!(preview.source.to_string(), "alpaca.trades");
        // The reconnect re-seeds, keeps the preview and takes the `d` bar.
        let revised = next_candle(&mut stream).await;
        assert_eq!(revised.close, dec("101.8"));
        assert_eq!(revised.high, dec("102"));
        assert_eq!(revised.base_volume, Decimal::from(1500));
        assert!(!revised.is_final);
        assert_eq!(revised.source.to_string(), "alpaca.ws");
        drop(stream);
    }
}
