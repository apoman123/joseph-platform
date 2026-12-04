// SPDX-License-Identifier: AGPL-3.0-only
//! Order-book port, venue routing and live books shared by subscribers.
//!
//! [`OrderBooks`] keeps one upstream subscription per instrument while any
//! client holds its stream. The feed task applies venue messages to a
//! [`LocalBook`], publishes at most one view per `publish_every`, publishes a
//! stale view when the book ages out, loses sync or disconnects, and resyncs
//! by reconnecting, which starts again from a venue snapshot.

use crate::{
    Clock, MarketError,
    book::{Applied, BookUpdate, LocalBook, MAX_DEPTH, SequenceRule},
};
use futures_util::{
    Stream, StreamExt,
    future::{BoxFuture, ready},
};
use joseph_contracts::{Instrument, MarketType, OrderBook, Source, Venue};
use std::{
    collections::HashMap,
    pin::Pin,
    sync::{Arc, Mutex, MutexGuard, PoisonError, Weak},
    time::Duration,
};
use tokio::{
    sync::broadcast,
    task::AbortHandle,
    time::{Instant, interval_at, sleep, sleep_until},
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
}

impl Default for BookSettings {
    /// Uses the Python service's five-second age limit, at most ten views
    /// a second and the v1 endpoint's default depth of 50.
    fn default() -> Self {
        Self {
            stale_after: Duration::from_secs(5),
            publish_every: Duration::from_millis(100),
            stream_depth: 50,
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

    /// Returns at most `depth` levels per side of `instrument`'s book. A
    /// synced, fresh live book serves the request when it keeps enough
    /// levels; otherwise a REST snapshot capped at the venue's limit does.
    /// Returns InvalidRequest unless `depth` is 1 to 1,000.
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
        if let Some(feed) = self.active(&instrument)
            && depth <= feed.capabilities.live_depth
        {
            let view = lock(&feed.book).view(
                &instrument,
                feed.capabilities.live_source,
                depth,
                self.clock.now_ms(),
                self.stale_after_ms(),
            );
            if !view.stale {
                return Ok(view);
            }
        }
        self.port
            .book_snapshot(instrument, depth.min(capabilities.snapshot_depth))
            .await
    }

    /// Subscribes to the shared live book of `instrument` from within the
    /// Tokio runtime. The stream starts with the current view when the book
    /// has one. Dropping the last stream cancels the upstream connection.
    /// Returns InvalidRequest for an instrument that no provider serves.
    pub fn subscribe(&self, instrument: Instrument) -> Result<OrderBookStream, MarketError> {
        let capabilities = self.port.book_capabilities(&instrument)?;
        let (feed, mut events) = {
            let mut feeds = self.feeds.lock().unwrap_or_else(PoisonError::into_inner);
            let active = feeds
                .get(&instrument)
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
        };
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
