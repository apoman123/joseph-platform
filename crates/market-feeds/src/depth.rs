// SPDX-License-Identifier: MIT
//! Level parsing, one-shot REST books and live book connections shared by
//! the order-book adapters.
//!
//! Venue modules turn each WebSocket text frame into book updates with a
//! [`Decode`] implementation; [`live`] runs it over one connection. The
//! shared synthetic fixtures in `joseph-market-engine/fixtures/books/` are
//! replayed by the Rust and Python suites alike (see `tests::replay`).

use crate::{normalize::exact_decimal, ws};
use futures_util::StreamExt;
use joseph_contracts::{Instrument, OrderBook, Source};
use joseph_market_core::{
    Clock, MarketError,
    book::{BookSnapshot, BookUpdate, Level, LocalBook, MAX_DEPTH, SequenceRule},
    books::BookStream,
};
use rust_decimal::Decimal;
use std::sync::Arc;

/// Largest WebSocket message of the order-book feeds: a full Coinbase
/// `level2` snapshot of a major pair is about 4 MB.
pub(crate) const MAX_BOOK_MESSAGE_BYTES: usize = 32 * 1024 * 1024;

/// Converts the text frames of one live book connection into book updates.
pub(crate) trait Decode: Send {
    /// Decodes `raw` received at UTC `now_ms`. Replies, pongs and other
    /// channels return no updates; a rejected subscription, a malformed
    /// push or a broken connection sequence returns an error, which ends
    /// the connection.
    fn frame(&mut self, raw: &str, now_ms: u64) -> Result<Vec<BookUpdate>, MarketError>;
}

/// Opens `channel` (followed by the `more` subscriptions) and decodes its
/// frames with `decoder`, timestamping them with `clock`.
pub(crate) async fn live(
    channel: ws::Channel,
    more: Vec<String>,
    mut decoder: impl Decode + 'static,
    clock: Arc<dyn Clock>,
) -> Result<BookStream, MarketError> {
    let mut frames = ws::open_text(channel, MAX_BOOK_MESSAGE_BYTES, more).await?;
    Ok(Box::pin(async_stream::try_stream! {
        while let Some(frame) = frames.next().await {
            for update in decoder.frame(&frame?, clock.now_ms())? {
                yield update;
            }
        }
    }))
}

/// Parses `[price, quantity]` decimal-string pairs exactly. Returns
/// Unavailable for malformed numbers, a nonpositive price or a negative quantity.
pub(crate) fn levels(rows: &[(String, String)]) -> Result<Vec<Level>, MarketError> {
    rows.iter()
        .map(|(price, quantity)| level(exact_decimal(price)?, exact_decimal(quantity)?))
        .collect()
}

/// Parses decimal text as `levels` does but keeps the scale the venue sent
/// (`45917.0` stays `45917.0`), as checksummed books need.
pub(crate) fn text_decimal(raw: &str) -> Result<Decimal, MarketError> {
    if !raw
        .bytes()
        .all(|byte| byte.is_ascii_digit() || matches!(byte, b'-' | b'.'))
    {
        return Err(MarketError::Unavailable);
    }
    Decimal::from_str_exact(raw).map_err(|_| MarketError::Unavailable)
}

/// Parses `[price, quantity]` text pairs keeping the venue's scale.
pub(crate) fn text_levels<P: AsRef<str>, Q: AsRef<str>>(
    rows: &[(P, Q)],
) -> Result<Vec<Level>, MarketError> {
    rows.iter()
        .map(|(price, quantity)| {
            level(
                text_decimal(price.as_ref())?,
                text_decimal(quantity.as_ref())?,
            )
        })
        .collect()
}

/// Converts an RFC 3339 time `raw` with up to nanosecond precision (Kraken,
/// Coinbase) to UTC epoch milliseconds, dropping the sub-millisecond part.
pub(crate) fn rfc3339_floor_ms(raw: &str) -> Result<u64, MarketError> {
    let time: jiff::Timestamp = raw.parse().map_err(|_| MarketError::Unavailable)?;
    u64::try_from(time.as_millisecond()).map_err(|_| MarketError::Unavailable)
}

/// Returns the level `(price, quantity)`, or Unavailable for a nonpositive
/// price or a negative quantity.
pub(crate) fn level(price: Decimal, quantity: Decimal) -> Result<Level, MarketError> {
    if price.is_sign_negative() || price.is_zero() || quantity.is_sign_negative() {
        return Err(MarketError::Unavailable);
    }
    Ok((price, quantity))
}

/// Builds the v1 book of `instrument` from a REST `snapshot` labelled
/// `source`, keeping the best `depth` levels per side. Like the Python
/// service, a one-shot book is stale only when it is crossed.
pub(crate) fn rest_book(
    instrument: &Instrument,
    source: Source,
    snapshot: BookSnapshot,
    depth: usize,
) -> OrderBook {
    let received_at_ms = snapshot.received_at_ms;
    let mut book = LocalBook::new(SequenceRule::SnapshotsOnly, MAX_DEPTH);
    // A crossed snapshot keeps its levels and is reported as stale.
    let _ = book.apply(BookUpdate::Snapshot(snapshot));
    book.view(instrument, source, depth, received_at_ms, u64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal::Decimal;

    /// Builds a decimal-string pair from `price` and `quantity`.
    fn row(price: &str, quantity: &str) -> (String, String) {
        (price.into(), quantity.into())
    }

    /// Parses exact pairs and rejects malformed or out-of-range levels.
    #[test]
    fn parses_levels_exactly() {
        let parsed = levels(&[row("59780.10", "0.0050"), row("1", "0")]).unwrap();
        assert_eq!(parsed[0], (Decimal::new(597_801, 1), Decimal::new(5, 3)));
        for bad in [
            row("0", "1"),
            row("-1", "1"),
            row("1", "-1"),
            row("1e3", "1"),
        ] {
            assert!(levels(&[bad]).is_err());
        }
    }

    /// Sorts and truncates a snapshot and flags a crossed one as stale.
    #[test]
    fn builds_rest_books() {
        let instrument: Instrument = "binance:perp:BTCUSDT".parse().unwrap();
        let source: Source = "binance.rest".parse().unwrap();
        let snapshot = |bid: i64| BookSnapshot {
            bids: vec![
                (Decimal::from(bid - 1), Decimal::ONE),
                (Decimal::from(bid), Decimal::ONE),
            ],
            asks: vec![(Decimal::from(101), Decimal::ONE)],
            sequence: Some(7),
            venue_ts_ms: 5,
            received_at_ms: 6,
            checksum: None,
        };
        let book = rest_book(&instrument, source, snapshot(100), 1);
        assert!(!book.stale);
        assert_eq!(book.bids.len(), 1);
        assert_eq!(book.bids[0].0, Decimal::from(100));
        assert_eq!(
            (
                book.venue_sequence,
                book.snapshot_ts_ms,
                book.received_at_ms
            ),
            (Some(7), 5, 6)
        );
        assert!(rest_book(&instrument, source, snapshot(102), 5).stale);
    }

    /// Keeps the venue's scale and rejects malformed text.
    #[test]
    fn parses_text_levels() {
        let parsed = text_levels(&[("45917.0", "0.00100000")]).unwrap();
        assert_eq!(parsed[0].0.to_string(), "45917.0");
        assert_eq!(parsed[0].1.to_string(), "0.00100000");
        assert!(text_levels(&[("1e3", "1")]).is_err());
        assert!(text_levels(&[("0", "1")]).is_err());
        assert!(text_levels(&[("1", "-1")]).is_err());
        assert_eq!(
            rfc3339_floor_ms("2026-12-06T14:59:14.423933571Z").unwrap(),
            1_796_569_154_423
        );
        assert_eq!(
            rfc3339_floor_ms("2026-12-06T14:59:14Z").unwrap(),
            1_796_569_154_000
        );
        assert!(rfc3339_floor_ms("yesterday").is_err());
    }
}

/// Replays the shared order-book fixtures of
/// `joseph-market-engine/fixtures/books/{venue}/`, which the Python suite
/// replays as well, so both services must reach the same contract JSON.
///
/// A case lists `messages` (`transport` `ws` or `rest`, `received_at_ms`,
/// `text` and an optional REST `status`), the expected `outcomes` (one per
/// message: `skipped` when it holds no update, `error` when it is rejected,
/// otherwise each update's `changed`, `ignored` or sync-loss reason joined
/// by `+`), the `view` to take (`now_ms`, `depth`, `stale_after_ms`,
/// `source`) and the expected contract `book`. `params` holds venue
/// settings and `live_depth` overrides the feed's depth.
#[cfg(test)]
pub(crate) mod fixtures {
    use super::*;
    use joseph_market_core::book::{Applied, OutOfSync};
    use serde_json::Value;
    use std::{fs, path::Path};

    /// Parses a REST reply `(status, body, now_ms)` into a snapshot.
    pub(crate) type Rest<'a> = &'a dyn Fn(u16, &[u8], u64) -> Result<BookSnapshot, MarketError>;

    /// Returns the fixture cases of `venue` as `(file name, case)` pairs.
    pub(crate) fn cases(venue: &str) -> Vec<(String, Value)> {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../joseph-market-engine/fixtures/books")
            .join(venue);
        let mut cases: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
            .map(|path| {
                let name = path.file_name().unwrap().to_string_lossy().into_owned();
                let case = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
                (name, case)
            })
            .collect();
        cases.sort_by(|a, b| a.0.cmp(&b.0));
        assert!(!cases.is_empty(), "no fixtures in {}", dir.display());
        cases
    }

    /// Returns the fixture name of an apply outcome.
    fn outcome(applied: Result<Applied, OutOfSync>) -> &'static str {
        match applied {
            Ok(Applied::Changed) => "changed",
            Ok(Applied::Ignored) => "ignored",
            Err(OutOfSync::NoSnapshot) => "no_snapshot",
            Err(OutOfSync::Gap) => "gap",
            Err(OutOfSync::Crossed) => "crossed",
            Err(OutOfSync::InvalidLevel) => "invalid_level",
            Err(OutOfSync::UnexpectedDelta) => "unexpected_delta",
            Err(OutOfSync::Checksum) => "checksum",
        }
    }

    /// Replays `case` (named `name`) through `decoder` and `rest` into a
    /// book under `rule` keeping `live_depth` levels, and checks the
    /// outcomes and the final contract view.
    pub(crate) fn replay(
        name: &str,
        case: &Value,
        decoder: &mut dyn Decode,
        rest: Rest<'_>,
        rule: SequenceRule,
        live_depth: usize,
    ) {
        let instrument: Instrument = case["instrument_id"].as_str().unwrap().parse().unwrap();
        let live_depth = case
            .get("live_depth")
            .and_then(Value::as_u64)
            .map_or(live_depth, |depth| usize::try_from(depth).unwrap());
        let mut book = LocalBook::new(rule, live_depth);
        let mut outcomes = Vec::new();
        for message in case["messages"].as_array().unwrap() {
            let at = message["received_at_ms"].as_u64().unwrap();
            let text = message["text"].as_str().unwrap();
            let updates = if message["transport"] == "rest" {
                let status = message.get("status").and_then(Value::as_u64).unwrap_or(200);
                rest(u16::try_from(status).unwrap(), text.as_bytes(), at)
                    .map(|snapshot| vec![BookUpdate::Snapshot(snapshot)])
            } else {
                decoder.frame(text, at)
            };
            outcomes.push(match updates {
                Err(_) => "error".to_owned(),
                Ok(updates) if updates.is_empty() => "skipped".to_owned(),
                Ok(updates) => updates
                    .into_iter()
                    .map(|update| outcome(book.apply(update)))
                    .collect::<Vec<_>>()
                    .join("+"),
            });
        }
        let expected: Vec<String> = serde_json::from_value(case["outcomes"].clone()).unwrap();
        assert_eq!(outcomes, expected, "{name}");
        let view = &case["view"];
        let actual = book.view(
            &instrument,
            view["source"].as_str().unwrap().parse().unwrap(),
            usize::try_from(view["depth"].as_u64().unwrap()).unwrap(),
            view["now_ms"].as_u64().unwrap(),
            view["stale_after_ms"].as_u64().unwrap(),
        );
        assert_eq!(
            serde_json::to_value(actual).unwrap(),
            case["book"],
            "{name}"
        );
    }
}
