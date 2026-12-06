// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Shared machinery of the securities broker adapters (port of
//! `adapters/brokers/base.py`).
//!
//! * [`EventBuffer`] turns broker callbacks into ordered [`VenueEvent`]s
//!   per Joseph account; the broker pump drains it into the OMS.
//! * [`Pacer`] keeps request rates under broker limits (IBKR 50 msg/s,
//!   Shioaji 250 orders/10 s and 25 queries/5 s).
//! * [`FailClosedBrokerAdapter`] declares a broker's documented
//!   capabilities but refuses every call before anything is sent (Cathay
//!   until its SDK arrives). Gated IBKR and SinoPac adapters refuse calls
//!   themselves, with [`gated_error`] and [`unavailable`].
//! * Helpers decode Joseph client order ids, mask account numbers and
//!   convert between broker floats and exact decimals.

use std::collections::{BTreeMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use joseph_execution_core::domain::accounts::TradingCapabilities;
use joseph_execution_core::enums::{HealthState, TradingStatus};
use joseph_execution_core::error::{ErrorCode, ExecutionError};
use joseph_execution_core::ports::{
    PortResult, TradingAdapter, VenueAccountSnapshot, VenueEvent, VenueFill, VenueOrderRequest,
    VenueOrderState, VenuePosition, VenueSubmitResult,
};
use rust_decimal::Decimal;

use crate::pyfloat;

/// Maps a Joseph account id to its broker account number (or `None`).
pub type AccountLookup = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

/// Locks `mutex`, recovering the data of a poisoned lock (a panicking
/// holder never leaves broker state half-written in a way later calls
/// cannot read).
pub fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A broker [`TradingAdapter`] plus the hooks the broker pump uses.
pub trait BrokerAdapter: TradingAdapter {
    /// Binds `account_id` so broker events route to it; true when its
    /// broker account number is known.
    fn bind(&self, account_id: &str) -> bool;
    /// Lists the Joseph accounts with buffered events.
    fn event_accounts(&self) -> Vec<String>;
    /// Returns and clears the buffered events of `account_id`, in arrival
    /// order.
    fn drain_events(&self, account_id: &str) -> Vec<VenueEvent>;
    /// Re-reads broker state and buffers changes; returns the events
    /// buffered.
    fn resync(&self) -> usize;
    /// Disconnects.
    fn close(&self);
    /// Returns the names of the methods invoked so far (safety tests).
    fn calls(&self) -> Vec<String>;
    /// Streams the buffered events of `account_id` (never ends on its own).
    ///
    /// # Errors
    ///
    /// `LIVE_TRADING_DISABLED` while the adapter is gated.
    fn stream_account_events(&self, account_id: &str) -> PortResult<EventStream>;
}

/// Returns whether `text` (an IBKR `orderRef`) is a Joseph client order id,
/// with or without a child suffix.
pub fn is_joseph_client_id(text: &str) -> bool {
    client_id_parts(text).is_some()
}

/// Splits a Joseph client id `j` + 30 lowercase hex digits (+ an optional
/// `-suffix` of 1-8 lowercase letters or digits) into its creation-time
/// hex digits.
fn client_id_parts(text: &str) -> Option<&str> {
    let rest = text.strip_prefix('j')?;
    let (hex, suffix) = match rest.split_once('-') {
        Some((hex, suffix)) => (hex, Some(suffix)),
        None => (rest, None),
    };
    let lower_hex = |c: char| c.is_ascii_digit() || ('a'..='f').contains(&c);
    if hex.len() != 30 || !hex.chars().all(lower_hex) {
        return None;
    }
    if let Some(suffix) = suffix {
        let valid = |c: char| c.is_ascii_digit() || c.is_ascii_lowercase();
        if suffix.is_empty() || suffix.len() > 8 || !suffix.chars().all(valid) {
            return None;
        }
    }
    Some(&hex[..12])
}

/// Decodes the creation time (epoch ms) embedded in `client_order_id`:
/// client ids are `j` + the first 30 hex digits of a UUIDv7, whose first
/// 48 bits are the creation time. `None` for ids Joseph did not make.
pub fn client_order_ms(client_order_id: &str) -> Option<i64> {
    client_id_parts(client_order_id).and_then(|hex| i64::from_str_radix(hex, 16).ok())
}

/// Masks `account_number` for notes and logs: `***` followed by the last
/// four characters, or `***` alone for four characters or fewer.
pub fn mask(account_number: &str) -> String {
    let chars: Vec<char> = account_number.chars().collect();
    if chars.len() > 4 {
        let tail: String = chars[chars.len() - 4..].iter().collect();
        format!("***{tail}")
    } else {
        "***".to_owned()
    }
}

/// Returns `documented` capabilities marked `TRADING_UNAVAILABLE` with
/// `reason` appended to the notes.
pub fn unavailable(documented: &TradingCapabilities, reason: &str) -> TradingCapabilities {
    let mut caps = documented.clone();
    caps.status = TradingStatus::TradingUnavailable;
    caps.notes.push(reason.to_owned());
    caps
}

/// Builds the `LIVE_TRADING_DISABLED` refusal of `broker` raised before
/// anything is sent, explaining `reason`.
pub fn gated_error(broker: &str, reason: &str) -> ExecutionError {
    ExecutionError::adapter_unavailable(
        ErrorCode::LiveTradingDisabled,
        format!("{broker} trading is unavailable: {reason}"),
    )
}

/// Returns an `AdapterUnavailableError` with Python's default code
/// (`VENUE_UNAVAILABLE`) and `message`.
pub fn unavailable_error(message: impl Into<String>) -> ExecutionError {
    ExecutionError::adapter_unavailable(ErrorCode::VenueUnavailable, message)
}

/// Converts the broker float `text` (price, shares) to its shortest
/// decimal (`base.exact_decimal`); zero for text that is not a finite
/// float in the decimal range.
pub fn exact_decimal(text: &str) -> Decimal {
    pyfloat::text_to_decimal(text).unwrap_or(Decimal::ZERO)
}

/// Converts `value` to the float a broker SDK requires, losslessly
/// (`base.exact_float`).
///
/// # Errors
///
/// `VALIDATION_FAILED` (refused before sending) when the value cannot
/// round-trip through a float.
pub fn exact_float(value: Decimal) -> PortResult<f64> {
    let result = pyfloat::from_decimal(value);
    if pyfloat::to_decimal(result) != Some(value) {
        return Err(ExecutionError::adapter_unavailable(
            ErrorCode::ValidationFailed,
            format!("{value} cannot be represented exactly"),
        ));
    }
    Ok(result)
}

/// A Python dict in insertion order (assignment keeps an existing key's
/// position, deletion forgets it).
#[derive(Debug, Clone)]
pub struct Ordered<K, V> {
    /// Entries in insertion order.
    entries: Vec<(K, V)>,
}

impl<K, V> Default for Ordered<K, V> {
    /// Returns an empty map.
    fn default() -> Self {
        Self {
            entries: Vec::new(),
        }
    }
}

impl<K: PartialEq, V> Ordered<K, V> {
    /// Returns the value of `key` for changing it.
    pub fn get_mut(&mut self, key: &K) -> Option<&mut V> {
        self.entries
            .iter_mut()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v)
    }

    /// Returns the value of `key`.
    pub fn get(&self, key: &K) -> Option<&V> {
        self.entries.iter().find(|(k, _)| k == key).map(|(_, v)| v)
    }

    /// Returns whether `key` is present.
    pub fn contains(&self, key: &K) -> bool {
        self.get(key).is_some()
    }

    /// Sets `key` to `value`, keeping the position of an existing key.
    pub fn insert(&mut self, key: K, value: V) {
        if let Some(entry) = self.entries.iter_mut().find(|(k, _)| *k == key) {
            entry.1 = value;
        } else {
            self.entries.push((key, value));
        }
    }

    /// Removes `key`.
    pub fn remove(&mut self, key: &K) {
        self.entries.retain(|(k, _)| k != key);
    }

    /// Returns the entries in insertion order.
    pub fn iter(&self) -> impl Iterator<Item = (&K, &V)> {
        self.entries.iter().map(|(k, v)| (k, v))
    }

    /// Returns the values in insertion order.
    pub fn values(&self) -> impl Iterator<Item = &V> {
        self.entries.iter().map(|(_, v)| v)
    }

    /// Returns the value of `key`, inserting `make()` first when absent.
    pub fn get_or_insert_with(&mut self, key: K, make: impl FnOnce() -> V) -> &mut V {
        let index = match self.entries.iter().position(|(k, _)| *k == key) {
            Some(index) => index,
            None => {
                self.entries.push((key, make()));
                self.entries.len() - 1
            }
        };
        &mut self.entries[index].1
    }
}

/// Ordered private-stream events per Joseph account.
#[derive(Debug, Default)]
pub struct EventBuffer {
    /// Buffered events by account.
    events: BTreeMap<String, Vec<VenueEvent>>,
    /// Accounts in the order their first buffered event arrived.
    order: Vec<String>,
    /// Last sequence number handed out.
    seq: u64,
    /// Last buffered (status, filled) per `account|client id`.
    last: BTreeMap<String, VenueOrderState>,
    /// Venue fill ids already buffered.
    fills: HashSet<String>,
}

impl EventBuffer {
    /// Returns an empty buffer.
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the next sequence number, increasing across all accounts.
    fn next(&mut self) -> u64 {
        self.seq += 1;
        self.seq
    }

    /// Appends `event` to the events of `account_id`.
    fn push(&mut self, account_id: &str, event: VenueEvent) {
        if !self.order.iter().any(|a| a == account_id) {
            self.order.push(account_id.to_owned());
        }
        self.events
            .entry(account_id.to_owned())
            .or_default()
            .push(event);
    }

    /// Buffers order `state` of `account_id` unless it repeats the last
    /// one (same status and filled quantity); true when buffered.
    pub fn order(&mut self, account_id: &str, state: VenueOrderState) -> bool {
        let key = format!("{account_id}|{}", state.client_order_id);
        if let Some(last) = self.last.get(&key)
            && last.status == state.status
            && last.filled_base == state.filled_base
        {
            return false;
        }
        self.last.insert(key, state.clone());
        let sequence = self.next();
        self.push(
            account_id,
            VenueEvent {
                account_id: account_id.to_owned(),
                sequence,
                order: Some(state),
                fill: None,
                position: None,
                balance: None,
                resync: false,
            },
        );
        true
    }

    /// Buffers `fill` of `account_id` once per venue fill id; true when
    /// buffered.
    pub fn fill(&mut self, account_id: &str, fill: VenueFill) -> bool {
        if !self.fills.insert(fill.exchange_fill_id.clone()) {
            return false;
        }
        let sequence = self.next();
        self.push(
            account_id,
            VenueEvent {
                account_id: account_id.to_owned(),
                sequence,
                order: None,
                fill: Some(fill),
                position: None,
                balance: None,
                resync: false,
            },
        );
        true
    }

    /// Returns and clears the buffered events of `account_id`.
    pub fn drain(&mut self, account_id: &str) -> Vec<VenueEvent> {
        self.order.retain(|a| a != account_id);
        self.events.remove(account_id).unwrap_or_default()
    }

    /// Lists the accounts with buffered events, in first-arrival order.
    pub fn account_ids(&self) -> Vec<String> {
        self.order
            .iter()
            .filter(|a| self.events.get(*a).is_some_and(|e| !e.is_empty()))
            .cloned()
            .collect()
    }
}

/// An endless iterator over the buffered events of one account, polling
/// the adapter's buffer (`EventBuffer.stream`).
pub struct EventStream {
    /// Drains the account's buffered events.
    drain: Box<dyn FnMut() -> Vec<VenueEvent> + Send>,
    /// Events drained but not yet returned.
    pending: VecDeque<VenueEvent>,
    /// Poll interval.
    poll: Duration,
}

impl std::fmt::Debug for EventStream {
    /// Writes the pending count.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EventStream")
            .field("pending", &self.pending.len())
            .finish_non_exhaustive()
    }
}

impl EventStream {
    /// Returns a stream that calls `drain` every `poll` until events arrive.
    pub fn new(drain: Box<dyn FnMut() -> Vec<VenueEvent> + Send>, poll: Duration) -> Self {
        Self {
            drain,
            pending: VecDeque::new(),
            poll,
        }
    }
}

impl Iterator for EventStream {
    type Item = VenueEvent;

    /// Blocks until the next event of the account arrives.
    fn next(&mut self) -> Option<VenueEvent> {
        loop {
            if let Some(event) = self.pending.pop_front() {
                return Some(event);
            }
            self.pending.extend((self.drain)());
            if self.pending.is_empty() {
                std::thread::sleep(self.poll);
            }
        }
    }
}

/// Time source and sleeper of a [`Pacer`] (tests inject a fake).
pub trait PaceClock: Send + Sync {
    /// Returns monotonic seconds.
    fn now_s(&self) -> f64;
    /// Sleeps `seconds`.
    fn sleep_s(&self, seconds: f64);
}

/// The process's monotonic clock.
#[derive(Debug)]
pub struct SystemPaceClock {
    /// Time zero.
    origin: Instant,
}

impl Default for SystemPaceClock {
    /// Returns a clock starting now.
    fn default() -> Self {
        Self {
            origin: Instant::now(),
        }
    }
}

impl PaceClock for SystemPaceClock {
    /// Returns seconds since the clock was created.
    fn now_s(&self) -> f64 {
        self.origin.elapsed().as_secs_f64()
    }

    /// Sleeps the thread for `seconds`.
    fn sleep_s(&self, seconds: f64) {
        if seconds > 0.0 {
            std::thread::sleep(Duration::from_secs_f64(seconds));
        }
    }
}

/// Sliding-window rate limiter: at most `limit` requests per `window_s`.
pub struct Pacer {
    /// Requests per window (0 or less disables pacing).
    limit: usize,
    /// Window length in seconds.
    window_s: f64,
    /// Time source.
    clock: Arc<dyn PaceClock>,
    /// Send times inside the window; held while waiting, so waiting
    /// callers are served one at a time.
    sent: Mutex<VecDeque<f64>>,
    /// Times `acquire` had to sleep (tests and diagnostics).
    waits: AtomicU64,
}

impl std::fmt::Debug for Pacer {
    /// Writes the limit and window.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Pacer")
            .field("limit", &self.limit)
            .field("window_s", &self.window_s)
            .finish_non_exhaustive()
    }
}

impl Pacer {
    /// Returns a pacer of `limit` requests per `window_s` on the system
    /// clock.
    pub fn new(limit: usize, window_s: f64) -> Self {
        Self::with_clock(limit, window_s, Arc::new(SystemPaceClock::default()))
    }

    /// Returns a pacer of `limit` requests per `window_s` on `clock`.
    pub fn with_clock(limit: usize, window_s: f64, clock: Arc<dyn PaceClock>) -> Self {
        Self {
            limit,
            window_s,
            clock,
            sent: Mutex::new(VecDeque::new()),
            waits: AtomicU64::new(0),
        }
    }

    /// Returns how often `acquire` had to wait.
    pub fn waits(&self) -> u64 {
        self.waits.load(Ordering::Relaxed)
    }

    /// Waits until one more request fits the window.
    pub fn acquire(&self) {
        if self.limit == 0 {
            return;
        }
        let mut sent = lock(&self.sent);
        loop {
            let now = self.clock.now_s();
            while sent.front().is_some_and(|t| now - t >= self.window_s) {
                sent.pop_front();
            }
            if sent.len() < self.limit {
                sent.push_back(now);
                return;
            }
            self.waits.fetch_add(1, Ordering::Relaxed);
            let oldest = sent.front().copied().unwrap_or(now);
            self.clock.sleep_s(self.window_s - (now - oldest));
        }
    }
}

/// Documented broker capabilities without any ability to trade.
///
/// Fail-closed by construction: it has no SDK client and no connection.
/// Every account and trading call records its name and returns
/// `LIVE_TRADING_DISABLED` before anything is sent, and `capabilities`
/// reports `TRADING_UNAVAILABLE`.
pub struct FailClosedBrokerAdapter {
    /// Capabilities the broker would offer.
    documented: TradingCapabilities,
    /// Why trading is unavailable (shown to users and in every refusal).
    reason: String,
    /// Names of the methods invoked.
    calls: Mutex<Vec<String>>,
}

impl std::fmt::Debug for FailClosedBrokerAdapter {
    /// Writes the broker code.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FailClosedBrokerAdapter")
            .field("broker", &self.documented.venue)
            .finish_non_exhaustive()
    }
}

impl FailClosedBrokerAdapter {
    /// Returns an adapter declaring `documented` and refusing with
    /// `reason`.
    pub fn new(documented: TradingCapabilities, reason: &str) -> Self {
        Self {
            documented,
            reason: reason.to_owned(),
            calls: Mutex::new(Vec::new()),
        }
    }

    /// Records a call of `method` and returns the refusal.
    fn refuse(&self, method: &str) -> ExecutionError {
        lock(&self.calls).push(method.to_owned());
        gated_error(&self.documented.venue, &self.reason)
    }
}

impl TradingAdapter for FailClosedBrokerAdapter {
    /// Returns the broker code.
    fn name(&self) -> String {
        self.documented.venue.clone()
    }

    /// Returns the documented capabilities, `TRADING_UNAVAILABLE`, with
    /// the reason appended to the notes.
    fn capabilities(&self, _account_id: &str) -> PortResult<TradingCapabilities> {
        Ok(unavailable(&self.documented, &self.reason))
    }

    /// Returns `UNAVAILABLE`.
    fn health(&self) -> PortResult<HealthState> {
        Ok(HealthState::Unavailable)
    }

    /// Refuses.
    fn account_snapshot(&self, _account_id: &str) -> PortResult<VenueAccountSnapshot> {
        Err(self.refuse("account_snapshot"))
    }

    /// Refuses.
    fn list_open_orders(&self, _account_id: &str) -> PortResult<Vec<VenueOrderState>> {
        Err(self.refuse("list_open_orders"))
    }

    /// Refuses.
    fn list_positions(&self, _account_id: &str) -> PortResult<Vec<VenuePosition>> {
        Err(self.refuse("list_positions"))
    }

    /// Refuses.
    fn list_recent_fills(&self, _account_id: &str, _since_ms: i64) -> PortResult<Vec<VenueFill>> {
        Err(self.refuse("list_recent_fills"))
    }

    /// Refuses before sending anything.
    fn submit_order(&self, _request: &VenueOrderRequest) -> PortResult<VenueSubmitResult> {
        Err(self.refuse("submit_order"))
    }

    /// Refuses.
    fn cancel_order(
        &self,
        _account_id: &str,
        _client_order_id: &str,
    ) -> PortResult<VenueOrderState> {
        Err(self.refuse("cancel_order"))
    }

    /// Refuses.
    fn amend_order(
        &self,
        _account_id: &str,
        _client_order_id: &str,
        _limit_price: Option<Decimal>,
        _trigger_price: Option<Decimal>,
        _quantity_base: Option<Decimal>,
    ) -> PortResult<VenueOrderState> {
        Err(self.refuse("amend_order"))
    }

    /// Refuses.
    fn get_order_by_client_id(
        &self,
        _account_id: &str,
        _client_order_id: &str,
    ) -> PortResult<Option<VenueOrderState>> {
        Err(self.refuse("get_order_by_client_id"))
    }
}

impl BrokerAdapter for FailClosedBrokerAdapter {
    /// Accepts no account bindings.
    fn bind(&self, _account_id: &str) -> bool {
        false
    }

    /// Lists no accounts (nothing is ever buffered).
    fn event_accounts(&self) -> Vec<String> {
        Vec::new()
    }

    /// Returns no events (nothing is ever sent).
    fn drain_events(&self, _account_id: &str) -> Vec<VenueEvent> {
        Vec::new()
    }

    /// Does nothing.
    fn resync(&self) -> usize {
        0
    }

    /// Does nothing.
    fn close(&self) {}

    /// Returns the refused methods.
    fn calls(&self) -> Vec<String> {
        lock(&self.calls).clone()
    }

    /// Refuses; nothing is streamed.
    fn stream_account_events(&self, _account_id: &str) -> PortResult<EventStream> {
        Err(self.refuse("stream_account_events"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use joseph_execution_core::enums::OrderState;

    /// Returns an order state of `cid` with `status` and `filled`.
    fn state(cid: &str, status: OrderState, filled: i64) -> VenueOrderState {
        VenueOrderState {
            client_order_id: cid.to_owned(),
            exchange_order_id: None,
            status,
            filled_base: Decimal::from(filled),
            reason: None,
            ts_ms: 0,
        }
    }

    /// Checks client id decoding and masking.
    #[test]
    fn client_ids_and_masks() {
        let cid = format!("j{:012x}{:018x}", 1_795_000_000_000_i64, 7);
        assert!(is_joseph_client_id(&cid));
        assert!(is_joseph_client_id(&format!("{cid}-tp1")));
        assert!(!is_joseph_client_id(&format!("{cid}-")));
        assert!(!is_joseph_client_id(&format!("{cid}-TOOLONG99")));
        assert!(!is_joseph_client_id("manual-order"));
        assert_eq!(client_order_ms(&cid), Some(1_795_000_000_000));
        assert_eq!(client_order_ms("x"), None);
        assert_eq!(mask("DU1234567"), "***4567");
        assert_eq!(mask("1234"), "***");
    }

    /// Checks that repeats are dropped and fills are deduplicated.
    #[test]
    fn event_buffer_orders_and_deduplicates() {
        let mut buffer = EventBuffer::new();
        assert!(buffer.order("a", state("c1", OrderState::Acknowledged, 0)));
        assert!(!buffer.order("a", state("c1", OrderState::Acknowledged, 0)));
        assert!(buffer.order("b", state("c2", OrderState::Acknowledged, 0)));
        assert!(buffer.order("a", state("c1", OrderState::PartiallyFilled, 1)));
        assert_eq!(buffer.account_ids(), vec!["a", "b"]);
        let events = buffer.drain("a");
        assert_eq!(
            events.iter().map(|e| e.sequence).collect::<Vec<_>>(),
            [1, 3]
        );
        assert_eq!(buffer.account_ids(), vec!["b"]);
        assert!(buffer.drain("a").is_empty());
    }

    /// A fake clock whose sleeps advance its time.
    #[derive(Default)]
    struct FakeClock {
        /// Current time and the recorded sleeps.
        state: Mutex<(f64, Vec<f64>)>,
    }

    impl PaceClock for FakeClock {
        /// Returns the fake time.
        fn now_s(&self) -> f64 {
            lock(&self.state).0
        }

        /// Records `seconds` and advances the time by it.
        fn sleep_s(&self, seconds: f64) {
            let mut state = lock(&self.state);
            state.0 += seconds;
            state.1.push(seconds);
        }
    }

    /// Checks that the pacer waits once the window is full (Python
    /// `test_pacer_limits_requests_per_window`).
    #[test]
    fn pacer_limits_requests_per_window() {
        let clock = Arc::new(FakeClock::default());
        let pacer = Pacer::with_clock(2, 1.0, clock.clone());
        for _ in 0..3 {
            pacer.acquire();
        }
        assert_eq!(pacer.waits(), 1);
        assert_eq!(lock(&clock.state).1, vec![1.0]);
        Pacer::new(0, 1.0).acquire();
    }

    /// Checks exact float conversions.
    #[test]
    fn exact_floats() {
        assert_eq!(exact_float(Decimal::new(60_001, 2)).unwrap(), 600.01);
        let too_precise: Decimal = "600.1234567890123456789".parse().unwrap();
        let err = exact_float(too_precise).unwrap_err();
        assert_eq!(err.code, ErrorCode::ValidationFailed);
        assert!(err.is_unavailable());
        assert_eq!(exact_decimal("190.0"), Decimal::from(190));
    }
}
