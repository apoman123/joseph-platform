// SPDX-License-Identifier: MIT
//! Order-book port, venue routing and live books shared by subscribers.
//!
//! [`OrderBooks`] keeps one upstream subscription per instrument while any
//! client holds its stream. The feed task applies venue messages to a
//! [`LocalBook`], publishes at most one view per `publish_every`, publishes a
//! stale view when the book ages out, loses sync or disconnects, and resyncs
//! by reconnecting, which starts again from a venue snapshot.
//!
//! A snapshot request opens the same shared feed on demand and keeps it for
//! `idle_after` past the last request, so polling clients such as the paper
//! simulator read the live book instead of the venue's REST endpoint. A
//! request waits up to `sync_wait` for a fresh live view; only then, or when
//! it asks for more levels than the live feed keeps, does it fall back to one
//! REST snapshot per instrument and `rest_every`, shared by concurrent callers.

use crate::{
    Clock, MarketError,
    book::{Applied, BookUpdate, LocalBook, MAX_DEPTH, SequenceRule},
};
use futures_util::{
    Stream, StreamExt,
    future::{BoxFuture, ready},
};
use joseph_contracts::{Instrument, MarketType, OrderBook, Source, Venue};
use rust_decimal::Decimal;
use std::{
    collections::HashMap,
    pin::Pin,
    sync::{Arc, Mutex, MutexGuard, PoisonError, Weak},
    time::Duration,
};
use tokio::{
    sync::{Mutex as AsyncMutex, broadcast},
    task::AbortHandle,
    time::{Instant, interval_at, sleep, sleep_until, timeout_at},
};

/// Normalized venue book messages of one connection, ending on disconnect.
pub type BookStream = Pin<Box<dyn Stream<Item = Result<BookUpdate, MarketError>> + Send>>;
/// Views of a shared live book or recoverable feed errors.
pub type OrderBookStream = Pin<Box<dyn Stream<Item = Result<Arc<OrderBook>, MarketError>> + Send>>;
/// One published view or feed error.
type BookEvent = Result<Arc<OrderBook>, MarketError>;

/// First delay before reconnecting a failed book feed.
const FIRST_RETRY: Duration = Duration::from_millis(250);
/// Longest delay between reconnects.
const MAX_RETRY: Duration = Duration::from_secs(8);
/// Delay after a venue throttle.
const THROTTLE_RETRY: Duration = Duration::from_secs(60);
/// Connection lifetime after which the reconnect delay starts over.
const STABLE_CONNECTION: Duration = Duration::from_secs(30);
/// Views buffered per subscriber; a lagging subscriber skips to newer views.
const SUBSCRIBER_BUFFER: usize = 64;
/// Time a venue's refusal of an instrument's live feed is answered from
/// memory instead of reconnecting. Only venues with a live feed consult it.
const REJECTED_FOR: Duration = Duration::from_secs(60);
/// Age after which an unused REST fallback entry is pruned.
const REST_ENTRY_TTL: Duration = Duration::from_secs(60);

/// What a provider offers for one instrument's order book.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BookCapabilities {
    /// Numbering rule of the live increments.
    pub rule: SequenceRule,
    /// Most levels per side the live feed maintains.
    pub live_depth: usize,
    /// Most levels per side one REST snapshot returns.
    pub snapshot_depth: usize,
    /// Provenance label of live books.
    pub live_source: Source,
}

/// Read-only port for order-book snapshots and live book messages.
pub trait BookPort: Send + Sync {
    /// Returns the book capabilities for `instrument`, or InvalidRequest when
    /// the provider does not serve its venue, market type or native ID syntax.
    fn book_capabilities(&self, instrument: &Instrument) -> Result<BookCapabilities, MarketError>;

    /// Fetches a one-shot REST book of at most `depth` levels per side for `instrument`.
    fn book_snapshot(
        &self,
        instrument: Instrument,
        depth: usize,
    ) -> BoxFuture<'_, Result<OrderBook, MarketError>>;

    /// Opens a live book connection for `instrument`. The stream starts with
    /// a snapshot, continues with increments and ends on disconnect.
    /// Dropping it releases the connection.
    fn connect_book(
        &self,
        instrument: Instrument,
    ) -> BoxFuture<'_, Result<BookStream, MarketError>>;
}

/// Routes book requests by venue and market type to registered providers.
#[derive(Clone, Default)]
pub struct BookRouter {
    /// Provider serving each venue and market type.
    routes: HashMap<(Venue, MarketType), Arc<dyn BookPort>>,
}

impl BookRouter {
    /// Creates a router with no routes.
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the router with `provider` serving `venue` and `market_type`,
    /// replacing any earlier provider for that pair.
    pub fn route(
        mut self,
        venue: Venue,
        market_type: MarketType,
        provider: Arc<dyn BookPort>,
    ) -> Self {
        self.routes.insert((venue, market_type), provider);
        self
    }

    /// Returns the registered venue and market-type pairs in sorted order.
    pub fn routes(&self) -> Vec<(Venue, MarketType)> {
        let mut routes: Vec<_> = self.routes.keys().copied().collect();
        routes.sort();
        routes
    }

    /// Returns the provider for `instrument` or InvalidRequest when none is registered.
    fn provider(&self, instrument: &Instrument) -> Result<&Arc<dyn BookPort>, MarketError> {
        self.routes
            .get(&(instrument.venue(), instrument.market_type()))
            .ok_or(MarketError::InvalidRequest(
                "venue or market type has no Rust order book",
            ))
    }
}

impl BookPort for BookRouter {
    /// Returns the routed provider's book capabilities for `instrument`.
    fn book_capabilities(&self, instrument: &Instrument) -> Result<BookCapabilities, MarketError> {
        self.provider(instrument)?.book_capabilities(instrument)
    }

    /// Validates `instrument` and forwards the snapshot request for `depth` levels.
    fn book_snapshot(
        &self,
        instrument: Instrument,
        depth: usize,
    ) -> BoxFuture<'_, Result<OrderBook, MarketError>> {
        match self
            .book_capabilities(&instrument)
            .and_then(|_| self.provider(&instrument))
        {
            Ok(provider) => provider.book_snapshot(instrument, depth),
            Err(err) => Box::pin(ready(Err(err))),
        }
    }

    /// Validates `instrument` and opens the routed provider's live book.
    fn connect_book(
        &self,
        instrument: Instrument,
    ) -> BoxFuture<'_, Result<BookStream, MarketError>> {
        match self
            .book_capabilities(&instrument)
            .and_then(|_| self.provider(&instrument))
        {
            Ok(provider) => provider.connect_book(instrument),
            Err(err) => Box::pin(ready(Err(err))),
        }
    }
}

/// Timing and depth of the shared live books.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BookSettings {
    /// Age of the last applied message after which a book is stale.
    pub stale_after: Duration,
    /// Shortest interval between two published views of one book.
    pub publish_every: Duration,
    /// Levels per side in each published view.
    pub stream_depth: usize,
    /// Time a book opened by snapshot requests stays open after the last
    /// one. Zero serves snapshots from running streams only.
    pub idle_after: Duration,
    /// Longest wait of a snapshot request for a fresh live view.
    pub sync_wait: Duration,
    /// Shortest interval between two REST fallback snapshots of one instrument.
    pub rest_every: Duration,
}

impl Default for BookSettings {
    /// Uses the Python service's five-second age limit, at most ten views
    /// a second and the v1 endpoint's default depth of 50; on-demand books
    /// stay open a minute, requests wait 3 s for them and fall back to at
    /// most one REST snapshot per instrument a second.
    fn default() -> Self {
        Self {
            stale_after: Duration::from_secs(5),
            publish_every: Duration::from_millis(100),
            stream_depth: 50,
            idle_after: Duration::from_secs(60),
            sync_wait: Duration::from_secs(3),
            rest_every: Duration::from_secs(1),
        }
    }
}

/// Snapshot and live order-book use cases over an injected book port.
#[derive(Clone)]
pub struct OrderBooks {
    /// Upstream snapshot and live book transport.
    port: Arc<dyn BookPort>,
    /// Time source for staleness and views.
    clock: Arc<dyn Clock>,
    /// Timing and depth of the live books.
    settings: BookSettings,
    /// One feed task per instrument, leased by its active subscribers.
    feeds: Arc<Mutex<HashMap<Instrument, Weak<SharedBook>>>>,
    /// Feeds held open for snapshot requests, with their expiry.
    held: Arc<Mutex<HashMap<Instrument, Held>>>,
    /// Last REST fallback per instrument; its lock makes callers share one request.
    rest: Arc<Mutex<HashMap<Instrument, RestSlot>>>,
    /// Instruments whose live feed a venue refused as invalid, with the time
    /// and reason. Only the snapshot path of venues with a live feed consults
    /// it; a snapshot-only venue serves every request itself.
    rejected: Arc<Mutex<HashMap<Instrument, (Instant, &'static str)>>>,
}

/// A feed kept open by snapshot requests.
struct Held {
    /// Lease on the running feed; holding it keeps the feed open.
    _lease: Arc<SharedBook>,
    /// Time after which the lease is released.
    until: Instant,
}

/// The last REST fallback of one instrument; its lock serializes fetches.
type RestSlot = Arc<AsyncMutex<Option<RestEntry>>>;

/// A REST fallback snapshot and when it was fetched.
struct RestEntry {
    /// Fetch time.
    at: Instant,
    /// Levels per side requested.
    depth: usize,
    /// The venue's book.
    book: OrderBook,
}

/// Returns `book` with at most `depth` levels per side.
fn truncated(mut book: OrderBook, depth: usize) -> OrderBook {
    book.bids.truncate(depth);
    book.asks.truncate(depth);
    book.depth = book.bids.len().max(book.asks.len()) as u64;
    book
}

/// Locks `map`, recovering the state if a holder panicked.
fn guard<T>(map: &Mutex<T>) -> MutexGuard<'_, T> {
    map.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A lease on a running book feed. Only the feed task owns the sender.
struct SharedBook {
    /// Weak channel handle for adding receivers while the feed is alive.
    events: broadcast::WeakSender<BookEvent>,
    /// Book state shared with the feed task.
    book: Arc<Mutex<LocalBook>>,
    /// Capabilities resolved when the feed started.
    capabilities: BookCapabilities,
    /// Cancels the feed once the last subscriber drops its lease.
    task: AbortHandle,
}

impl Drop for SharedBook {
    /// Cancels the feed task and releases its venue connection.
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Locks `book`, recovering the state if a holder panicked.
fn lock(book: &Mutex<LocalBook>) -> MutexGuard<'_, LocalBook> {
    book.lock().unwrap_or_else(PoisonError::into_inner)
}

impl OrderBooks {
    /// Creates the service over `port`, timestamping views with `clock` and
    /// running live books with `settings`.
    pub fn new(port: Arc<dyn BookPort>, clock: Arc<dyn Clock>, settings: BookSettings) -> Self {
        Self {
            port,
            clock,
            settings,
            feeds: Arc::default(),
            held: Arc::default(),
            rest: Arc::default(),
            rejected: Arc::default(),
        }
    }

    /// Returns the book capabilities for `instrument`, or InvalidRequest
    /// when no provider serves it.
    pub fn capabilities(&self, instrument: &Instrument) -> Result<BookCapabilities, MarketError> {
        self.port.book_capabilities(instrument)
    }

    /// Returns the number of instruments with a running live feed.
    pub fn live_feeds(&self) -> usize {
        self.feeds
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .values()
            .filter(|feed| feed.strong_count() > 0)
            .count()
    }

    /// Returns the running feed for `instrument`, if any.
    fn active(&self, instrument: &Instrument) -> Option<Arc<SharedBook>> {
        self.feeds
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(instrument)
            .and_then(Weak::upgrade)
    }

    /// Returns the best bid and ask of `instrument`'s live book while one is
    /// open, synced and fresh, without opening one.
    pub fn live_top(&self, instrument: &Instrument) -> Option<(Decimal, Decimal)> {
        let feed = self.active(instrument)?;
        let view = lock(&feed.book).view(
            instrument,
            feed.capabilities.live_source,
            1,
            self.clock.now_ms(),
            self.stale_after_ms(),
        );
        match (view.stale, view.bids.first(), view.asks.first()) {
            (false, Some(bid), Some(ask)) => Some((bid.0, ask.0)),
            _ => None,
        }
    }

    /// Returns the number of instruments held open by snapshot requests.
    pub fn held_feeds(&self) -> usize {
        guard(&self.held).len()
    }

    /// Returns at most `depth` levels per side of `instrument`'s book from
    /// within the Tokio runtime. A synced, fresh live book serves the
    /// request when it keeps enough levels (or the REST endpoint keeps no
    /// more); the request opens or keeps that book open and waits up to
    /// `sync_wait` for it. Otherwise a paced REST snapshot capped at the
    /// venue's limit serves it; a provider without a live feed (live depth
    /// 0) serves every request itself. Returns InvalidRequest unless `depth`
    /// is 1 to 1,000, or when a venue with a live feed refused the
    /// instrument's stream; a snapshot-only venue's stream refusal never
    /// blocks its REST book.
    pub async fn snapshot(
        &self,
        instrument: Instrument,
        depth: usize,
    ) -> Result<OrderBook, MarketError> {
        if !(1..=MAX_DEPTH).contains(&depth) {
            return Err(MarketError::InvalidRequest(
                "depth must be between 1 and 1000",
            ));
        }
        let capabilities = self.port.book_capabilities(&instrument)?;
        // The refusal guard keeps snapshot requests from reconnecting a live
        // feed the venue refused. A snapshot-only venue (live depth 0) never
        // connects — it computes every book itself — so its stream refusal
        // says nothing about its REST book and must not block one.
        if capabilities.live_depth > 0
            && let Some((at, reason)) = guard(&self.rejected).get(&instrument).copied()
            && at.elapsed() < REJECTED_FOR
        {
            return Err(MarketError::InvalidRequest(reason));
        }
        if (depth <= capabilities.live_depth
            || capabilities.live_depth >= capabilities.snapshot_depth)
            && let Some(view) = self.live_view(&instrument, capabilities, depth).await?
        {
            return Ok(view);
        }
        let depth = depth.min(capabilities.snapshot_depth);
        if capabilities.live_depth == 0 {
            // A provider without a live feed (the DEMO venue) is no venue
            // to pace: it computes every book.
            return self.port.book_snapshot(instrument, depth).await;
        }
        self.rest_snapshot(instrument, depth).await
    }

    /// Returns a fresh live view of `instrument` with `depth` levels per
    /// side, holding its feed open and waiting for it when on-demand books
    /// are enabled, or None when no fresh view arrives in time.
    async fn live_view(
        &self,
        instrument: &Instrument,
        capabilities: BookCapabilities,
        depth: usize,
    ) -> Result<Option<OrderBook>, MarketError> {
        let (feed, mut events) = if self.settings.idle_after.is_zero() {
            let Some(feed) = self.active(instrument) else {
                return Ok(None);
            };
            (feed, None)
        } else {
            let (feed, events) = self.feed(instrument, capabilities);
            self.hold(instrument, feed.clone());
            (feed, Some(events))
        };
        let deadline = Instant::now() + self.settings.sync_wait;
        loop {
            let view = lock(&feed.book).view(
                instrument,
                feed.capabilities.live_source,
                depth,
                self.clock.now_ms(),
                self.stale_after_ms(),
            );
            if !view.stale {
                return Ok(Some(view));
            }
            let Some(events) = events.as_mut() else {
                return Ok(None);
            };
            match timeout_at(deadline, events.recv()).await {
                Ok(Ok(Err(MarketError::InvalidRequest(reason)))) => {
                    guard(&self.rejected).insert(instrument.clone(), (Instant::now(), reason));
                    guard(&self.held).remove(instrument);
                    return Err(MarketError::InvalidRequest(reason));
                }
                Ok(Ok(_) | Err(broadcast::error::RecvError::Lagged(_))) => {}
                Ok(Err(broadcast::error::RecvError::Closed)) | Err(_) => return Ok(None),
            }
        }
    }

    /// Keeps `feed` of `instrument` open until `idle_after` from now; a
    /// reaper task releases it once no request has renewed it.
    fn hold(&self, instrument: &Instrument, feed: Arc<SharedBook>) {
        let until = Instant::now() + self.settings.idle_after;
        let reap = {
            let mut held = guard(&self.held);
            let reap = !held.contains_key(instrument);
            held.insert(
                instrument.clone(),
                Held {
                    _lease: feed,
                    until,
                },
            );
            reap
        };
        if !reap {
            return;
        }
        let held = Arc::downgrade(&self.held);
        let instrument = instrument.clone();
        tokio::spawn(async move {
            loop {
                let Some(held) = held.upgrade() else { break };
                let until = {
                    let mut entries = guard(&held);
                    match entries.get(&instrument) {
                        None => break,
                        Some(entry) if entry.until <= Instant::now() => {
                            entries.remove(&instrument);
                            break;
                        }
                        Some(entry) => entry.until,
                    }
                };
                drop(held);
                sleep_until(until).await;
            }
        });
    }

    /// Fetches a REST book of `instrument` with `depth` levels per side,
    /// reusing a snapshot of at least that depth fetched within `rest_every`.
    /// Concurrent callers wait for one request.
    async fn rest_snapshot(
        &self,
        instrument: Instrument,
        depth: usize,
    ) -> Result<OrderBook, MarketError> {
        let slot = {
            let mut rest = guard(&self.rest);
            rest.retain(|_, slot| {
                Arc::strong_count(slot) > 1
                    || slot.try_lock().is_ok_and(|entry| {
                        entry
                            .as_ref()
                            .is_some_and(|entry| entry.at.elapsed() < REST_ENTRY_TTL)
                    })
            });
            rest.entry(instrument.clone()).or_default().clone()
        };
        let mut entry = slot.lock().await;
        if let Some(cached) = entry.as_ref()
            && cached.depth >= depth
            && cached.at.elapsed() < self.settings.rest_every
        {
            return Ok(truncated(cached.book.clone(), depth));
        }
        let book = self.port.book_snapshot(instrument, depth).await?;
        *entry = Some(RestEntry {
            at: Instant::now(),
            depth,
            book: book.clone(),
        });
        Ok(book)
    }

    /// Subscribes to the shared live book of `instrument` from within the
    /// Tokio runtime. The stream starts with the current view when the book
    /// has one. Dropping the last stream (and the expiry of any snapshot
    /// hold) cancels the upstream connection. Returns InvalidRequest for an
    /// instrument that no provider serves.
    pub fn subscribe(&self, instrument: Instrument) -> Result<OrderBookStream, MarketError> {
        let capabilities = self.port.book_capabilities(&instrument)?;
        let (feed, mut events) = self.feed(&instrument, capabilities);
        let initial = {
            let book = lock(&feed.book);
            (!book.is_empty()).then(|| self.view(&book, &instrument, feed.capabilities))
        };
        Ok(Box::pin(async_stream::stream! {
            if let Some(view) = initial {
                yield Ok(view);
            }
            loop {
                match events.recv().await {
                    Ok(event) => yield event,
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
            drop(feed);
        }))
    }

    /// Returns a lease on the running feed of `instrument` and a receiver of
    /// its events, starting the feed with `capabilities` when none runs.
    fn feed(
        &self,
        instrument: &Instrument,
        capabilities: BookCapabilities,
    ) -> (Arc<SharedBook>, broadcast::Receiver<BookEvent>) {
        {
            let mut feeds = self.feeds.lock().unwrap_or_else(PoisonError::into_inner);
            let active = feeds
                .get(instrument)
                .and_then(Weak::upgrade)
                .and_then(|feed| {
                    let events = feed.events.upgrade()?.subscribe();
                    Some((feed, events))
                });
            active.unwrap_or_else(|| {
                let (sender, receiver) = broadcast::channel(SUBSCRIBER_BUFFER);
                let book = Arc::new(Mutex::new(LocalBook::new(
                    capabilities.rule,
                    capabilities.live_depth,
                )));
                let events = sender.downgrade();
                let task = tokio::spawn(self.clone().run(
                    instrument.clone(),
                    capabilities,
                    book.clone(),
                    sender,
                ));
                let feed = Arc::new(SharedBook {
                    events,
                    book,
                    capabilities,
                    task: task.abort_handle(),
                });
                feeds.retain(|_, feed| feed.strong_count() > 0);
                feeds.insert(instrument.clone(), Arc::downgrade(&feed));
                (feed, receiver)
            })
        }
    }

    /// Returns the age limit in milliseconds.
    fn stale_after_ms(&self) -> u64 {
        u64::try_from(self.settings.stale_after.as_millis()).unwrap_or(u64::MAX)
    }

    /// Returns the published view of `book` for `instrument` with `capabilities`.
    fn view(
        &self,
        book: &LocalBook,
        instrument: &Instrument,
        capabilities: BookCapabilities,
    ) -> Arc<OrderBook> {
        Arc::new(book.view(
            instrument,
            capabilities.live_source,
            self.settings.stream_depth,
            self.clock.now_ms(),
            self.stale_after_ms(),
        ))
    }

    /// Runs the live book of `instrument` into `book` and publishes views
    /// and errors on `sender`. Loss of sync or a disconnect publishes a stale
    /// view and reconnects with backoff; an invalid request stops the feed.
    async fn run(
        self,
        instrument: Instrument,
        capabilities: BookCapabilities,
        book: Arc<Mutex<LocalBook>>,
        sender: broadcast::Sender<BookEvent>,
    ) {
        let publish = |sender: &broadcast::Sender<BookEvent>| {
            let view = self.view(&lock(&book), &instrument, capabilities);
            let stale = view.stale;
            // No subscriber only means the lease is being dropped.
            let _ = sender.send(Ok(view));
            stale
        };
        let tick = (self.settings.stale_after / 2).max(Duration::from_millis(10));
        let mut retry = FIRST_RETRY;
        loop {
            let connected_at = Instant::now();
            let failure = match self.port.connect_book(instrument.clone()).await {
                Ok(mut upstream) => {
                    let mut next_publish = Instant::now();
                    let mut dirty = false;
                    let mut stale_published = false;
                    let mut age = interval_at(Instant::now() + tick, tick);
                    loop {
                        tokio::select! {
                            update = upstream.next() => match update {
                                Some(Ok(update)) => {
                                    let outcome = lock(&book).apply(update);
                                    match outcome {
                                        Ok(Applied::Changed) => dirty = true,
                                        Ok(Applied::Ignored) => {}
                                        // The book lost sync: reconnect for a new snapshot.
                                        Err(_) => break None,
                                    }
                                    if dirty && Instant::now() >= next_publish {
                                        stale_published = publish(&sender);
                                        dirty = false;
                                        next_publish = Instant::now() + self.settings.publish_every;
                                    }
                                }
                                Some(Err(err)) => break Some(err),
                                None => break Some(MarketError::Disconnected),
                            },
                            () = sleep_until(next_publish), if dirty => {
                                stale_published = publish(&sender);
                                dirty = false;
                                next_publish = Instant::now() + self.settings.publish_every;
                            }
                            _ = age.tick() => {
                                let stale = {
                                    let book = lock(&book);
                                    !book.is_empty()
                                        && self.clock.now_ms().saturating_sub(book.received_at_ms())
                                            > self.stale_after_ms()
                                };
                                if stale && !stale_published {
                                    stale_published = publish(&sender);
                                }
                            }
                        }
                    }
                }
                Err(err) => Some(err),
            };
            if connected_at.elapsed() >= STABLE_CONNECTION {
                retry = FIRST_RETRY;
            }
            let had_levels = {
                let mut book = lock(&book);
                book.invalidate();
                !book.is_empty()
            };
            if had_levels {
                publish(&sender);
            }
            let delay = match failure {
                Some(MarketError::InvalidRequest(reason)) => {
                    guard(&self.rejected).insert(instrument.clone(), (Instant::now(), reason));
                    let _ = sender.send(Err(MarketError::InvalidRequest(reason)));
                    break;
                }
                Some(MarketError::RateLimited) => {
                    let _ = sender.send(Err(MarketError::RateLimited));
                    THROTTLE_RETRY
                }
                Some(err) => {
                    let _ = sender.send(Err(err));
                    retry
                }
                None => retry,
            };
            sleep(delay).await;
            retry = (2 * retry).min(MAX_RETRY);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::book::{BookDelta, BookSnapshot};
    use rust_decimal::Decimal;
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
    use tokio::sync::Notify;

    /// Clock the tests advance by hand.
    #[derive(Default)]
    struct ManualClock(AtomicU64);

    impl Clock for ManualClock {
        /// Returns the stored UTC milliseconds.
        fn now_ms(&self) -> u64 {
            self.0.load(Ordering::SeqCst)
        }
    }

    /// Provider whose connections replay scripted messages.
    struct Scripted {
        /// Messages of each successive connection; later connections reuse the last.
        sessions: Vec<Vec<BookUpdate>>,
        /// Connections opened.
        opened: AtomicUsize,
        /// Signals each dropped connection.
        closed: Arc<Notify>,
        /// REST snapshots served.
        snapshots: AtomicUsize,
    }

    /// Signals when a scripted connection is dropped.
    struct Lease(Arc<Notify>);

    impl Drop for Lease {
        /// Notifies the test that the connection ended.
        fn drop(&mut self) {
            self.0.notify_one();
        }
    }

    impl BookPort for Scripted {
        /// Serves Bybit perpetuals with contiguous increments.
        fn book_capabilities(
            &self,
            instrument: &Instrument,
        ) -> Result<BookCapabilities, MarketError> {
            if instrument.venue() != Venue::Bybit {
                return Err(MarketError::InvalidRequest("not Bybit"));
            }
            Ok(BookCapabilities {
                rule: SequenceRule::Contiguous,
                live_depth: 200,
                snapshot_depth: 500,
                live_source: "bybit.ws".parse().unwrap(),
            })
        }

        /// Returns an empty REST book.
        fn book_snapshot(
            &self,
            instrument: Instrument,
            _depth: usize,
        ) -> BoxFuture<'_, Result<OrderBook, MarketError>> {
            self.snapshots.fetch_add(1, Ordering::SeqCst);
            let book = LocalBook::new(SequenceRule::Contiguous, 1).view(
                &instrument,
                "bybit.rest".parse().unwrap(),
                1,
                0,
                0,
            );
            Box::pin(ready(Ok(book)))
        }

        /// Replays the next scripted session, then stays open.
        fn connect_book(
            &self,
            _instrument: Instrument,
        ) -> BoxFuture<'_, Result<BookStream, MarketError>> {
            let index = self.opened.fetch_add(1, Ordering::SeqCst);
            if self.sessions.is_empty() {
                return Box::pin(ready(Err(MarketError::InvalidRequest("unlisted"))));
            }
            let messages = self.sessions[index.min(self.sessions.len() - 1)].clone();
            let lease = Lease(self.closed.clone());
            Box::pin(async move {
                let stream: BookStream = Box::pin(async_stream::stream! {
                    let _lease = lease;
                    for message in messages {
                        yield Ok(message);
                    }
                    std::future::pending::<()>().await;
                });
                Ok(stream)
            })
        }
    }

    /// Builds a one-level snapshot with `sequence` and best bid `bid`.
    fn snapshot(sequence: u64, bid: i64) -> BookUpdate {
        BookUpdate::Snapshot(BookSnapshot {
            bids: vec![(Decimal::from(bid), Decimal::ONE)],
            asks: vec![(Decimal::from(1_000), Decimal::ONE)],
            sequence: Some(sequence),
            venue_ts_ms: 1,
            received_at_ms: 1,
            ..BookSnapshot::default()
        })
    }

    /// Builds a contiguous increment `sequence` setting bid `bid`.
    fn delta(sequence: u64, bid: i64) -> BookUpdate {
        BookUpdate::Delta(BookDelta {
            first: sequence,
            last: sequence,
            bids: vec![(Decimal::from(bid), Decimal::ONE)],
            ..BookDelta::default()
        })
    }

    /// Builds the service over `sessions` with immediate publication.
    fn service(sessions: Vec<Vec<BookUpdate>>) -> (OrderBooks, Arc<Scripted>) {
        let port = Arc::new(Scripted {
            sessions,
            opened: AtomicUsize::new(0),
            closed: Arc::default(),
            snapshots: AtomicUsize::new(0),
        });
        let settings = BookSettings {
            publish_every: Duration::ZERO,
            idle_after: Duration::ZERO,
            ..BookSettings::default()
        };
        let books = OrderBooks::new(port.clone(), Arc::new(ManualClock::default()), settings);
        (books, port)
    }

    /// Collects views from `stream` until `done` accepts one.
    async fn until(
        stream: &mut OrderBookStream,
        done: impl Fn(&OrderBook) -> bool,
    ) -> Vec<Arc<OrderBook>> {
        let mut seen = Vec::new();
        tokio::time::timeout(Duration::from_secs(5), async {
            while let Some(event) = stream.next().await {
                let Ok(view) = event else { continue };
                let finished = done(&view);
                seen.push(view);
                if finished {
                    break;
                }
            }
        })
        .await
        .unwrap();
        seen
    }

    /// Publishes a stale view on a gap, reconnects and resyncs from the new snapshot.
    #[tokio::test]
    async fn resyncs_after_a_gap() {
        let (books, port) = service(vec![
            vec![snapshot(10, 100), delta(11, 101), delta(13, 102)],
            vec![snapshot(50, 200), delta(51, 201)],
        ]);
        let mut stream = books
            .subscribe("bybit:perp:BTCUSDT".parse().unwrap())
            .unwrap();
        let views = until(&mut stream, |view| view.venue_sequence == Some(51)).await;
        let stale = views.iter().position(|view| view.stale).unwrap();
        assert_eq!(views[stale].venue_sequence, Some(11));
        assert!(views[..stale].iter().all(|view| !view.stale));
        assert!(!views.last().unwrap().stale);
        assert_eq!(views.last().unwrap().bids[0].0, Decimal::from(201));
        assert_eq!(port.opened.load(Ordering::SeqCst), 2);
    }

    /// Shares one connection, serves REST from the live book and tears down after the last reader.
    #[tokio::test]
    async fn shares_one_subscription_per_instrument() {
        let (books, port) = service(vec![vec![snapshot(1, 100), delta(2, 101)]]);
        let instrument: Instrument = "bybit:perp:BTCUSDT".parse().unwrap();
        let mut first = books.subscribe(instrument.clone()).unwrap();
        until(&mut first, |view| view.venue_sequence == Some(2)).await;
        let mut second = books.subscribe(instrument.clone()).unwrap();
        let joined = until(&mut second, |_| true).await;
        assert_eq!(joined[0].venue_sequence, Some(2));
        assert_eq!(port.opened.load(Ordering::SeqCst), 1);
        assert_eq!(books.live_feeds(), 1);
        let live = books.snapshot(instrument.clone(), 10).await.unwrap();
        assert_eq!(live.source.to_string(), "bybit.ws");
        let rest = books.snapshot(instrument.clone(), 300).await.unwrap();
        assert_eq!(rest.source.to_string(), "bybit.rest");
        assert_eq!(port.snapshots.load(Ordering::SeqCst), 1);
        assert!(matches!(
            books.snapshot(instrument.clone(), 0).await,
            Err(MarketError::InvalidRequest(_))
        ));
        drop(first);
        assert!(
            tokio::time::timeout(Duration::from_millis(20), port.closed.notified())
                .await
                .is_err()
        );
        drop(second);
        tokio::time::timeout(Duration::from_secs(2), port.closed.notified())
            .await
            .unwrap();
        assert_eq!(books.live_feeds(), 0);
        assert!(
            books
                .subscribe("okx:perp:BTC-USDT-SWAP".parse().unwrap())
                .is_err()
        );
    }

    /// Publishes a stale view once the book ages out without messages.
    #[tokio::test]
    async fn marks_quiet_books_stale() {
        let port = Arc::new(Scripted {
            sessions: vec![vec![snapshot(1, 100)]],
            opened: AtomicUsize::new(0),
            closed: Arc::default(),
            snapshots: AtomicUsize::new(0),
        });
        let clock = Arc::new(ManualClock::default());
        clock.0.store(1, Ordering::SeqCst);
        let settings = BookSettings {
            stale_after: Duration::from_millis(40),
            publish_every: Duration::ZERO,
            stream_depth: 5,
            ..BookSettings::default()
        };
        let books = OrderBooks::new(port, clock.clone(), settings);
        let mut stream = books
            .subscribe("bybit:perp:BTCUSDT".parse().unwrap())
            .unwrap();
        let fresh = until(&mut stream, |_| true).await;
        assert!(!fresh[0].stale);
        clock.0.store(1_000, Ordering::SeqCst);
        let aged = until(&mut stream, |view| view.stale).await;
        assert_eq!(aged.last().unwrap().venue_sequence, Some(1));
    }

    /// Builds the service over `sessions` with on-demand books held `idle`
    /// and requests waiting `wait` for them.
    fn on_demand(
        sessions: Vec<Vec<BookUpdate>>,
        idle: Duration,
        wait: Duration,
    ) -> (OrderBooks, Arc<Scripted>) {
        let port = Arc::new(Scripted {
            sessions,
            opened: AtomicUsize::new(0),
            closed: Arc::default(),
            snapshots: AtomicUsize::new(0),
        });
        let settings = BookSettings {
            publish_every: Duration::ZERO,
            idle_after: idle,
            sync_wait: wait,
            ..BookSettings::default()
        };
        let books = OrderBooks::new(port.clone(), Arc::new(ManualClock::default()), settings);
        (books, port)
    }

    /// Opens one live book for repeated snapshots and closes it once idle.
    #[tokio::test]
    async fn opens_books_on_demand_and_closes_them_when_idle() {
        let (books, port) = on_demand(
            vec![vec![snapshot(1, 100), delta(2, 101)]],
            Duration::from_millis(100),
            Duration::from_secs(5),
        );
        let instrument: Instrument = "bybit:perp:BTCUSDT".parse().unwrap();
        let first = books.snapshot(instrument.clone(), 10).await.unwrap();
        assert_eq!(first.source.to_string(), "bybit.ws");
        assert!(!first.stale);
        let second = books.snapshot(instrument.clone(), 10).await.unwrap();
        assert_eq!(second.source.to_string(), "bybit.ws");
        assert_eq!(port.opened.load(Ordering::SeqCst), 1);
        assert_eq!(port.snapshots.load(Ordering::SeqCst), 0);
        assert_eq!((books.held_feeds(), books.live_feeds()), (1, 1));
        tokio::time::timeout(Duration::from_secs(2), port.closed.notified())
            .await
            .unwrap();
        assert_eq!((books.held_feeds(), books.live_feeds()), (0, 0));
    }

    /// Falls back to one paced REST snapshot when the live book is late or too shallow.
    #[tokio::test]
    async fn paces_rest_fallbacks() {
        let (books, port) = on_demand(
            vec![vec![]],
            Duration::from_secs(60),
            Duration::from_millis(30),
        );
        let instrument: Instrument = "bybit:perp:BTCUSDT".parse().unwrap();
        let late = books.snapshot(instrument.clone(), 10).await.unwrap();
        assert_eq!(late.source.to_string(), "bybit.rest");
        books.snapshot(instrument.clone(), 10).await.unwrap();
        assert_eq!(port.snapshots.load(Ordering::SeqCst), 1);
        books.snapshot(instrument.clone(), 400).await.unwrap();
        books.snapshot(instrument.clone(), 300).await.unwrap();
        assert_eq!(port.snapshots.load(Ordering::SeqCst), 2);
        assert_eq!(port.opened.load(Ordering::SeqCst), 1);
    }

    /// Remembers an instrument the venue rejected instead of reconnecting.
    #[tokio::test]
    async fn remembers_rejected_instruments() {
        let (books, port) = on_demand(Vec::new(), Duration::from_secs(60), Duration::from_secs(5));
        let instrument: Instrument = "bybit:perp:NOPEUSDT".parse().unwrap();
        for _ in 0..2 {
            assert!(matches!(
                books.snapshot(instrument.clone(), 10).await,
                Err(MarketError::InvalidRequest("unlisted"))
            ));
        }
        assert_eq!(port.opened.load(Ordering::SeqCst), 1);
        assert_eq!(port.snapshots.load(Ordering::SeqCst), 0);
        assert_eq!(books.held_feeds(), 0);
    }

    /// Provider of a snapshot-only venue: computes every book and refuses
    /// every live connect, like the engine's DEMO venue.
    struct SnapshotOnly {
        /// REST snapshots served.
        snapshots: AtomicUsize,
    }

    impl BookPort for SnapshotOnly {
        /// Serves the mock venue's books with no live depth.
        fn book_capabilities(
            &self,
            instrument: &Instrument,
        ) -> Result<BookCapabilities, MarketError> {
            if instrument.venue() != Venue::Mock {
                return Err(MarketError::InvalidRequest("not mock"));
            }
            Ok(BookCapabilities {
                rule: SequenceRule::SnapshotsOnly,
                live_depth: 0,
                snapshot_depth: MAX_DEPTH,
                live_source: Source::MOCK,
            })
        }

        /// Computes a two-level book of the mock venue.
        fn book_snapshot(
            &self,
            instrument: Instrument,
            depth: usize,
        ) -> BoxFuture<'_, Result<OrderBook, MarketError>> {
            self.snapshots.fetch_add(1, Ordering::SeqCst);
            let mut book = LocalBook::new(SequenceRule::SnapshotsOnly, depth.max(1));
            let applied = book.apply(BookUpdate::Snapshot(BookSnapshot {
                bids: vec![
                    (Decimal::from(100), Decimal::ONE),
                    (Decimal::from(99), Decimal::ONE),
                ],
                asks: vec![
                    (Decimal::from(1_000), Decimal::ONE),
                    (Decimal::from(1_001), Decimal::ONE),
                ],
                sequence: Some(1),
                venue_ts_ms: 0,
                received_at_ms: 0,
                ..BookSnapshot::default()
            }));
            assert!(applied.is_ok());
            Box::pin(ready(Ok(book.view(
                &instrument,
                Source::MOCK,
                depth,
                0,
                u64::MAX,
            ))))
        }

        /// Refuses: this venue publishes no live book.
        fn connect_book(
            &self,
            _instrument: Instrument,
        ) -> BoxFuture<'_, Result<BookStream, MarketError>> {
            Box::pin(ready(Err(MarketError::InvalidRequest(
                "the demo venue has no live order book",
            ))))
        }
    }

    /// A stream refusal of a snapshot-only venue still serves its REST book:
    /// the refusal guards the live connect it belongs to, never the books
    /// the venue computes on its own.
    #[tokio::test]
    async fn a_stream_refusal_does_not_block_a_snapshot_only_venue() {
        let port = Arc::new(SnapshotOnly {
            snapshots: AtomicUsize::new(0),
        });
        let books = OrderBooks::new(
            port.clone(),
            Arc::new(ManualClock::default()),
            BookSettings::default(),
        );
        let instrument: Instrument = "mock:perp:BTCUSD".parse().unwrap();
        // The orderbook stream subscription is refused, like the DEMO venue's.
        let mut stream = books.subscribe(instrument.clone()).unwrap();
        let refusal = tokio::time::timeout(Duration::from_secs(5), stream.next())
            .await
            .unwrap()
            .expect("the stream refuses")
            .unwrap_err();
        assert!(matches!(
            refusal,
            MarketError::InvalidRequest("the demo venue has no live order book")
        ));
        // The refusal must not poison the REST snapshot path.
        let book = books.snapshot(instrument.clone(), 5).await.unwrap();
        assert_eq!(book.source.to_string(), "mock");
        assert!(!book.stale);
        assert_eq!(book.bids.len(), 2);
        assert_eq!(book.asks.len(), 2);
        // And it keeps serving, request after request.
        books.snapshot(instrument.clone(), 5).await.unwrap();
        assert_eq!(port.snapshots.load(Ordering::SeqCst), 2);
    }

    /// A stream refusal still guards the snapshot path of a venue that has a
    /// live feed: the protection `remembers_rejected_instruments` pins for
    /// snapshot-driven refusals holds when the refusal arrives through the
    /// stream instead — no reconnect, no REST fallback for the refused
    /// instrument.
    #[tokio::test]
    async fn a_stream_refusal_still_guards_a_live_venue() {
        // Empty sessions: every connect refuses "unlisted", like a delisted
        // symbol on a live venue.
        let (books, port) = on_demand(Vec::new(), Duration::from_secs(60), Duration::from_secs(5));
        let instrument: Instrument = "bybit:perp:NOPEUSDT".parse().unwrap();
        let mut stream = books.subscribe(instrument.clone()).unwrap();
        let refusal = tokio::time::timeout(Duration::from_secs(5), stream.next())
            .await
            .unwrap()
            .expect("the stream refuses")
            .unwrap_err();
        assert!(matches!(refusal, MarketError::InvalidRequest("unlisted")));
        assert!(matches!(
            books.snapshot(instrument.clone(), 10).await,
            Err(MarketError::InvalidRequest("unlisted"))
        ));
        assert_eq!(port.opened.load(Ordering::SeqCst), 1);
        assert_eq!(port.snapshots.load(Ordering::SeqCst), 0);
    }

    /// Venue snapshot with a fixed top of book.
    struct Ticker;

    impl crate::snapshot::SnapshotPort for Ticker {
        /// Returns a snapshot whose best bid and ask are 1 and 2.
        fn snapshot<'a>(
            &'a self,
            instrument: &'a Instrument,
        ) -> BoxFuture<'a, Result<crate::snapshot::MarketSnapshot, MarketError>> {
            Box::pin(ready(Ok(crate::snapshot::MarketSnapshot {
                instrument: instrument.clone(),
                feed_state: joseph_contracts::FeedState::Poll,
                source: "bybit.rest".into(),
                as_of_ms: 0,
                last: None,
                mark: None,
                index: None,
                best_bid: Some(Decimal::ONE),
                best_ask: Some(Decimal::TWO),
                turnover_24h_quote: None,
                volume_24h_base: None,
                change_24h_pct: None,
                funding: None,
                open_interest: None,
            })))
        }
    }

    /// Takes the top of book from an open live book, never opening one.
    #[tokio::test]
    async fn overlays_the_live_top_on_snapshots() {
        use crate::snapshot::{BookTopSnapshots, SnapshotPort};
        let (books, port) = on_demand(
            vec![vec![snapshot(1, 100), delta(2, 101)]],
            Duration::from_secs(60),
            Duration::from_secs(5),
        );
        let instrument: Instrument = "bybit:perp:BTCUSDT".parse().unwrap();
        let snapshots = BookTopSnapshots::new(
            Arc::new(Ticker),
            Some(books.clone()),
            Arc::new(ManualClock::default()),
        );
        let before = snapshots.snapshot(&instrument).await.unwrap();
        assert_eq!(
            (before.best_bid, before.best_ask),
            (Some(1.into()), Some(2.into()))
        );
        assert_eq!(port.opened.load(Ordering::SeqCst), 0);
        books.snapshot(instrument.clone(), 10).await.unwrap();
        let after = snapshots.snapshot(&instrument).await.unwrap();
        assert_eq!(
            (after.best_bid, after.best_ask),
            (Some(101.into()), Some(1_000.into()))
        );
    }

    /// Forwards a router rejection without opening a connection.
    #[tokio::test]
    async fn routes_books_by_venue() {
        let (_, port) = service(vec![vec![]]);
        let router = BookRouter::new().route(Venue::Bybit, MarketType::Perp, port.clone());
        assert_eq!(router.routes(), [(Venue::Bybit, MarketType::Perp)]);
        assert!(matches!(
            router
                .connect_book("bybit:spot:S_BTCUSDT".parse().unwrap())
                .await,
            Err(MarketError::InvalidRequest(_))
        ));
        assert!(
            router
                .book_snapshot("bybit:perp:BTCUSDT".parse().unwrap(), 5)
                .await
                .is_ok()
        );
    }
}
